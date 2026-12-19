//! `oledify --probe`: read-only hardware check. Changes nothing on screen.
//! Prints (and logs) what Oledify can control on each monitor.

use crate::win::{capture::Capturer, ddc, gamma, monitors, vibrance::Nvapi};

pub fn run() {
    let mut out = String::new();
    let nv = Nvapi::load();
    out += &format!(
        "NVAPI: {}\n",
        if nv.is_some() {
            "loaded"
        } else {
            "not available"
        }
    );
    for m in monitors::enumerate() {
        out += &format!(
            "\n{} ({})\n  key: {}\n  HDR: {}\n",
            m.name, m.gdi_name, m.key, m.hdr
        );
        match gamma::get(&m.gdi_name) {
            Some(r) => {
                out += &format!(
                    "  gamma ramp: readable (R[20]={}, identity would be {})\n",
                    r[0][20],
                    20 * 257
                )
            }
            None => out += "  gamma ramp: NOT readable\n",
        }
        if let Some(nv) = &nv {
            out += &format!("  vibrance: {:?}\n", nv.level(&m.gdi_name));
        }
        out += &format!("  DDC/CI brightness: {:?}\n", ddc::read(m.hmonitor));
        match Capturer::new(&m.gdi_name) {
            Ok(mut c) => {
                let mut stats = None;
                for _ in 0..20 {
                    if let Ok(Some(s)) = c.grab() {
                        stats = Some(s);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                out += &format!("  capture: ok, stats {stats:?} (None = screen didn't change)\n");
            }
            Err(e) => out += &format!("  capture: failed: {e}\n"),
        }
    }
    log::info!("probe:\n{out}");
    print!("{out}");
}
