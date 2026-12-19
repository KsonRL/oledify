//! Process-level Windows helpers: single instance, the compare signal,
//! start-with-Windows, the gamma-range unlock, and session-end notification.

use super::monitors::to_wide;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::OnceLock;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Holds a named mutex for the life of the process. None if another instance has it.
pub struct SingleInstance(HANDLE);

impl SingleInstance {
    pub fn acquire(name: &str) -> Option<SingleInstance> {
        let wide = to_wide(name);
        unsafe {
            let h = CreateMutexW(None, true, PCWSTR(wide.as_ptr())).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                return None;
            }
            Some(SingleInstance(h))
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Named manual-reset event: set while the settings window's "hold to compare" is pressed.
pub struct CompareSignal(HANDLE);
unsafe impl Send for CompareSignal {}

impl CompareSignal {
    pub fn open() -> Option<CompareSignal> {
        unsafe {
            CreateEventW(None, true, false, w!("Local\\OledifyCompare"))
                .ok()
                .map(CompareSignal)
        }
    }
    pub fn set(&self, on: bool) {
        unsafe {
            let _ = if on {
                SetEvent(self.0)
            } else {
                ResetEvent(self.0)
            };
        }
    }
    pub fn is_set(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

/// Named event that asks a running tray app to quit (used by `oledify --quit`).
pub fn quit_event() -> Option<CompareSignal> {
    unsafe {
        CreateEventW(None, true, false, w!("Local\\OledifyQuit"))
            .ok()
            .map(CompareSignal)
    }
}

impl Drop for CompareSignal {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn reg(args: &[&str]) -> bool {
    Command::new("reg.exe")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn set_start_with_windows(on: bool) {
    let ok = if on {
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        reg(&[
            "add",
            RUN_KEY,
            "/v",
            "Oledify",
            "/t",
            "REG_SZ",
            "/d",
            &format!("\"{exe}\""),
            "/f",
        ])
    } else {
        !is_start_with_windows() || reg(&["delete", RUN_KEY, "/v", "Oledify", "/f"])
    };
    if !ok {
        log::warn!("could not update start-with-Windows ({on})");
    }
}

pub fn is_start_with_windows() -> bool {
    reg(&["query", RUN_KEY, "/v", "Oledify"])
}

/// Ask (via an elevation prompt) to let Windows accept stronger gamma ramps.
pub fn request_gamma_unlock() {
    let params = to_wide(
        r#"add "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM" /v GdiIcmGammaRange /t REG_DWORD /d 256 /f"#,
    );
    unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            w!("reg.exe"),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        );
    }
}

pub fn launch_self(arg: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg(arg).spawn();
    }
}

static ON_END_SESSION: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0
                && let Some(f) = ON_END_SESSION.get()
            {
                f();
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// A hidden top-level window so Windows tells us about shutdown/sign-out.
/// Must be called on the thread that pumps messages.
pub fn watch_session_end(on_end: impl Fn() + Send + Sync + 'static) {
    let _ = ON_END_SESSION.set(Box::new(on_end));
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("OledifySessionWatcher"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let _ = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("OledifySessionWatcher"),
            w!("Oledify session watcher"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        );
    }
}

/// Pump pending window messages, waiting up to `timeout_ms` for one to arrive.
pub fn pump_messages(timeout_ms: u32) -> bool {
    unsafe {
        MsgWaitForMultipleObjects(None, false, timeout_ms, QS_ALLINPUT);
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        true
    }
}

/// Whether another process holds the named single-instance mutex.
pub fn is_running(name: &str) -> bool {
    let wide = to_wide(name);
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(wide.as_ptr())) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}
