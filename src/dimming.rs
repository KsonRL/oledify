//! Pure logic for dark-scene backlight dimming: frame statistics and the
//! backlight controller. No Windows calls here, so it is fully unit-testable.

use crate::curve::{DISPLAY_GAMMA, lift_for_backlight};

/// Brightness statistics of one (downsampled) frame, in encoded 0..1 luma.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStats {
    pub mean: f64,
    /// A high percentile (99.5th): "how bright are the highlights".
    pub high: f64,
}

impl FrameStats {
    pub const BRIGHT: FrameStats = FrameStats {
        mean: 1.0,
        high: 1.0,
    };
}

/// Compute stats from BGRA8 pixels.
pub fn stats_from_bgra(pixels: &[u8], width: usize, height: usize, stride: usize) -> FrameStats {
    let mut hist = [0u32; 256];
    let mut sum = 0.0f64;
    let mut n = 0u32;
    for y in 0..height {
        let row = &pixels[y * stride..y * stride + width * 4];
        for px in row.as_chunks::<4>().0 {
            let (b, g, r) = (px[0] as f64, px[1] as f64, px[2] as f64);
            let luma = 0.0722 * b + 0.7152 * g + 0.2126 * r;
            // Use the brightest channel for the histogram so saturated highlights count fully.
            let peak = px[0].max(px[1]).max(px[2]);
            hist[peak as usize] += 1;
            sum += luma;
            n += 1;
        }
    }
    if n == 0 {
        return FrameStats::BRIGHT;
    }
    let target = (n as f64 * 0.995).ceil() as u32;
    let mut acc = 0u32;
    let mut high = 255usize;
    for (i, count) in hist.iter().enumerate() {
        acc += count;
        if acc >= target {
            high = i;
            break;
        }
    }
    FrameStats {
        mean: sum / n as f64 / 255.0,
        high: high as f64 / 255.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DimSettings {
    /// Lowest backlight as a fraction of the user's normal brightness (e.g. 0.6).
    pub min_backlight: f64,
    /// Compensation strength (1.0 = exact for a linear monitor).
    pub compensation: f64,
}

/// Seconds for dimming to settle (dimming is slow; brightening is immediate).
pub const DIM_TIME_CONSTANT: f64 = 2.0;
/// Minimum seconds between downward brightness writes.
pub const DOWN_WRITE_INTERVAL: f64 = 2.0;
/// Smallest downward change worth writing, as a fraction of normal brightness.
pub const DOWN_WRITE_STEP: f64 = 0.05;
/// Headroom above the brightest content so highlights never clip.
pub const HEADROOM: f64 = 1.1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decision {
    /// New backlight fraction to send to the monitor, if any.
    pub write: Option<f64>,
    /// Encoded lift to apply in the gamma ramp right now.
    pub lift: f64,
}

#[derive(Debug, Clone)]
pub struct Controller {
    smoothed: f64,
    /// Backlight fraction currently on the monitor (as last confirmed).
    written: f64,
    /// Fraction requested but not yet confirmed.
    pending: Option<f64>,
    last_down_write: f64,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    pub fn new() -> Self {
        Controller {
            smoothed: 1.0,
            written: 1.0,
            pending: None,
            last_down_write: f64::NEG_INFINITY,
        }
    }

    pub fn written(&self) -> f64 {
        self.written
    }

    /// The monitor confirmed a brightness write.
    pub fn on_written(&mut self, fraction: f64) {
        self.written = fraction.clamp(0.0, 1.0);
        if self
            .pending
            .is_some_and(|p| (p - self.written).abs() < 0.02)
        {
            self.pending = None;
        }
    }

    /// The backlight that this frame calls for, before smoothing.
    pub fn desired(stats: FrameStats, s: &DimSettings) -> f64 {
        let high_linear = stats.high.clamp(0.0, 1.0).powf(DISPLAY_GAMMA);
        (high_linear * HEADROOM).clamp(s.min_backlight.clamp(0.05, 1.0), 1.0)
    }

    pub fn update(&mut self, stats: FrameStats, s: &DimSettings, now: f64, dt: f64) -> Decision {
        let desired = Self::desired(stats, s);
        if desired >= self.smoothed {
            self.smoothed = desired; // brighten immediately
        } else {
            let k = 1.0 - (-dt.max(0.0) / DIM_TIME_CONSTANT).exp();
            self.smoothed += (desired - self.smoothed) * k;
        }

        let reference = self.pending.unwrap_or(self.written);
        let mut write = None;
        if self.smoothed > reference + 0.005 {
            write = Some(self.smoothed);
        } else if reference - self.smoothed >= DOWN_WRITE_STEP
            && now - self.last_down_write >= DOWN_WRITE_INTERVAL
        {
            write = Some(self.smoothed);
            self.last_down_write = now;
        }
        if let Some(w) = write {
            self.pending = Some(w);
        }

        // Lift only for what the monitor actually shows, and never enough to clip highlights.
        let mut lift = lift_for_backlight(self.written, s.compensation);
        if stats.high > 0.0 {
            lift = lift.min((1.0 / stats.high).max(1.0));
        }
        Decision {
            write,
            lift: lift.max(1.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: DimSettings = DimSettings {
        min_backlight: 0.6,
        compensation: 1.0,
    };

    fn dark() -> FrameStats {
        FrameStats {
            mean: 0.05,
            high: 0.2,
        }
    }

    #[test]
    fn stats_of_uniform_frames() {
        let black = vec![0u8; 4 * 16 * 9];
        let st = stats_from_bgra(&black, 16, 9, 64);
        assert_eq!(st.high, 0.0);
        assert_eq!(st.mean, 0.0);
        let white = vec![255u8; 4 * 16 * 9];
        let st = stats_from_bgra(&white, 16, 9, 64);
        assert!((st.high - 1.0).abs() < 1e-9);
        assert!((st.mean - 1.0).abs() < 1e-3);
    }

    #[test]
    fn stats_respect_stride_and_tiny_highlights() {
        // 100 px wide, 10 rows, padded stride; one white pixel only (< 0.5%).
        let (w, h, stride) = (100, 10, 100 * 4 + 16);
        let mut px = vec![0u8; stride * h];
        px[0..4].copy_from_slice(&[255, 255, 255, 255]);
        let st = stats_from_bgra(&px, w, h, stride);
        assert_eq!(
            st.high, 0.0,
            "a single tiny highlight should not block dimming"
        );
        // padding bytes are ignored
        let mut padded = vec![0u8; stride * h];
        for y in 0..h {
            padded[y * stride + w * 4..(y + 1) * stride].fill(255);
        }
        assert_eq!(stats_from_bgra(&padded, w, h, stride).high, 0.0);
    }

    #[test]
    fn desired_follows_highlights_with_floor() {
        assert_eq!(Controller::desired(FrameStats::BRIGHT, &S), 1.0);
        assert_eq!(Controller::desired(dark(), &S), 0.6);
    }

    #[test]
    fn dims_slowly_and_rate_limited() {
        let mut c = Controller::new();
        let mut writes = vec![];
        let mut t = 0.0;
        for _ in 0..300 {
            t += 0.1;
            let d = c.update(dark(), &S, t, 0.1);
            if let Some(w) = d.write {
                writes.push((t, w));
                c.on_written(w);
            }
        }
        assert!(!writes.is_empty());
        // first write needs at least a 5% step: not instant
        assert!(writes[0].0 > 0.15, "first down write at {}", writes[0].0);
        for pair in writes.windows(2) {
            assert!(pair[1].0 - pair[0].0 >= DOWN_WRITE_INTERVAL - 1e-9);
        }
        assert!((c.written() - 0.6).abs() < 0.06);
    }

    #[test]
    fn brightens_immediately_and_never_clips() {
        let mut c = Controller::new();
        c.on_written(0.6);
        c.smoothed = 0.6;
        let d = c.update(FrameStats::BRIGHT, &S, 100.0, 0.1);
        assert_eq!(d.write, Some(1.0));
        // backlight not confirmed yet: lift must not push white past 1.0
        assert!(d.lift * FrameStats::BRIGHT.high <= 1.0 + 1e-12);
    }

    #[test]
    fn lift_compensates_written_backlight() {
        let mut c = Controller::new();
        c.on_written(0.6);
        c.smoothed = 0.6;
        let d = c.update(dark(), &S, 0.0, 0.1);
        let expected = lift_for_backlight(0.6, 1.0);
        assert!((d.lift - expected).abs() < 1e-9);
        assert!(d.lift * dark().high <= 1.0);
    }
}
