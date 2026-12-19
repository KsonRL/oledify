//! Monitor backlight over DDC/CI. Writes are slow (tens of ms), so each
//! monitor gets a worker thread; the engine only sends targets.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use windows::Win32::Devices::Display::*;
use windows::Win32::Graphics::Gdi::HMONITOR;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Brightness {
    pub min: u32,
    pub current: u32,
    pub max: u32,
}

struct Physical(Vec<PHYSICAL_MONITOR>);

impl Physical {
    fn open(hmonitor: isize) -> Option<Physical> {
        unsafe {
            let h = HMONITOR(hmonitor as *mut _);
            let mut n = 0u32;
            GetNumberOfPhysicalMonitorsFromHMONITOR(h, &mut n).ok()?;
            if n == 0 {
                return None;
            }
            let mut v = vec![PHYSICAL_MONITOR::default(); n as usize];
            GetPhysicalMonitorsFromHMONITOR(h, &mut v).ok()?;
            Some(Physical(v))
        }
    }

    fn get(&self) -> Option<Brightness> {
        let (mut min, mut cur, mut max) = (0, 0, 0);
        let ok = unsafe {
            GetMonitorBrightness(self.0[0].hPhysicalMonitor, &mut min, &mut cur, &mut max)
        } != 0;
        (ok && max > min).then_some(Brightness {
            min,
            current: cur,
            max,
        })
    }

    fn set(&self, value: u32) -> bool {
        unsafe { SetMonitorBrightness(self.0[0].hPhysicalMonitor, value) != 0 }
    }
}

impl Drop for Physical {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyPhysicalMonitors(&self.0);
        }
    }
}

/// Read the brightness once (used for restore bookkeeping).
pub fn read(hmonitor: isize) -> Option<Brightness> {
    Physical::open(hmonitor)?.get()
}

/// Write a brightness once (used by restore).
pub fn write(hmonitor: isize, value: u32) -> bool {
    Physical::open(hmonitor).is_some_and(|p| p.set(value))
}

pub struct DdcWorker {
    tx: Sender<Option<u32>>,
    confirmed: Receiver<u32>,
    pub initial: Brightness,
}

impl DdcWorker {
    /// Probe the monitor; None if it doesn't support DDC/CI brightness.
    pub fn spawn(hmonitor: isize) -> Option<DdcWorker> {
        let (tx, rx) = channel::<Option<u32>>();
        let (ctx, confirmed) = channel::<u32>();
        let (init_tx, init_rx) = channel::<Option<Brightness>>();
        thread::Builder::new()
            .name("oledify-ddc".into())
            .spawn(move || {
                let Some(phys) = Physical::open(hmonitor) else {
                    let _ = init_tx.send(None);
                    return;
                };
                let _ = init_tx.send(phys.get());
                while let Ok(msg) = rx.recv() {
                    let Some(mut value) = msg else { break };
                    // Coalesce: only the newest request matters.
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            Some(v) => value = v,
                            None => return,
                        }
                    }
                    if phys.set(value) {
                        let _ = ctx.send(value);
                    }
                }
            })
            .ok()?;
        let initial = init_rx.recv().ok().flatten()?;
        Some(DdcWorker {
            tx,
            confirmed,
            initial,
        })
    }

    pub fn request(&self, value: u32) {
        let _ = self.tx.send(Some(value));
    }

    /// Latest confirmed value, if any arrived since the last call.
    pub fn poll_confirmed(&self) -> Option<u32> {
        self.confirmed.try_iter().last()
    }
}

impl Drop for DdcWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(None);
    }
}
