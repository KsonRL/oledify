//! Pure tone-curve math: black crush, shadow contrast, backlight compensation,
//! and building a 3x256 gamma ramp on top of the monitor's original ramp.

/// Where the shadow toe hands back to the identity curve.
pub const KNEE: f64 = 0.35;

/// Display gamma used to convert a linear-light gain into an encoded-value gain.
pub const DISPLAY_GAMMA: f64 = 2.2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveParams {
    /// Inputs at or below this (0..=0.10) map to black.
    pub black_crush: f64,
    /// 0..=1: how much the shadows get deepened between the crush point and the knee.
    pub shadow_contrast: f64,
    /// Encoded-value multiplier (>= 1) that lifts the image to compensate for a dimmed backlight.
    pub lift: f64,
}

impl CurveParams {
    #[cfg(test)]
    pub const IDENTITY: CurveParams = CurveParams {
        black_crush: 0.0,
        shadow_contrast: 0.0,
        lift: 1.0,
    };

    /// Blend these params toward identity by `t` (1 = full effect, 0 = identity).
    pub fn scaled(&self, t: f64) -> CurveParams {
        let t = t.clamp(0.0, 1.0);
        CurveParams {
            black_crush: self.black_crush * t,
            shadow_contrast: self.shadow_contrast * t,
            lift: 1.0 + (self.lift - 1.0) * t,
        }
    }
}

/// The tone curve without lift. Monotonic, f(0)=0, f(1)=1, identity at or above KNEE.
pub fn tone(x: f64, black_crush: f64, shadow_contrast: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let c = black_crush.clamp(0.0, 0.10);
    let s = shadow_contrast.clamp(0.0, 1.0);
    if x <= c {
        return 0.0;
    }
    if x >= KNEE {
        return x;
    }
    // Cubic Hermite from (c, 0) to (KNEE, KNEE), slope matched to 1 at the knee.
    let t = (x - c) / (KNEE - c);
    let m1 = (KNEE - c) / KNEE; // f'(1) in t-space so dy/dx = 1 at the knee
    let m0 = m1 * (1.0 - s); // flatter start = deeper shadows
    let t2 = t * t;
    let t3 = t2 * t;
    let f = (t3 - 2.0 * t2 + t) * m0 + (-2.0 * t3 + 3.0 * t2) + (t3 - t2) * m1;
    KNEE * f
}

/// Full curve including lift, clamped to 0..=1.
pub fn curve(x: f64, p: &CurveParams) -> f64 {
    (tone(x, p.black_crush, p.shadow_contrast) * p.lift.max(1.0)).clamp(0.0, 1.0)
}

/// Convert a backlight fraction (0..1] and compensation strength into an encoded-value lift.
pub fn lift_for_backlight(backlight: f64, compensation: f64) -> f64 {
    let b = backlight.clamp(0.05, 1.0);
    let linear_gain = (1.0 / b).powf(compensation.clamp(0.0, 2.0));
    linear_gain.powf(1.0 / DISPLAY_GAMMA)
}

/// A gamma ramp: 3 channels (R, G, B) x 256 entries, 16-bit.
pub type Ramp = [[u16; 256]; 3];

#[cfg(test)]
pub fn identity_ramp() -> Ramp {
    let mut r = [[0u16; 256]; 3];
    for ch in r.iter_mut() {
        for (i, v) in ch.iter_mut().enumerate() {
            *v = (i as u32 * 257) as u16;
        }
    }
    r
}

/// Sample a channel of a ramp at y in 0..=1 with linear interpolation.
fn sample(ch: &[u16; 256], y: f64) -> f64 {
    let pos = y.clamp(0.0, 1.0) * 255.0;
    let i = pos.floor() as usize;
    if i >= 255 {
        return ch[255] as f64;
    }
    let frac = pos - i as f64;
    ch[i] as f64 * (1.0 - frac) + ch[i + 1] as f64 * frac
}

/// Build the ramp to apply: our curve first, then the monitor's original ramp
/// (so any calibration that was loaded is kept).
pub fn build_ramp(original: &Ramp, p: &CurveParams) -> Ramp {
    let mut out = [[0u16; 256]; 3];
    for (c, ch) in out.iter_mut().enumerate() {
        for (i, v) in ch.iter_mut().enumerate() {
            let y = curve(i as f64 / 255.0, p);
            *v = sample(&original[c], y).round().clamp(0.0, 65535.0) as u16;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> impl Iterator<Item = f64> {
        (0..=1000).map(|i| i as f64 / 1000.0)
    }

    #[test]
    fn identity_when_controls_are_zero() {
        for x in grid() {
            assert!((curve(x, &CurveParams::IDENTITY) - x).abs() < 1e-9, "x={x}");
        }
    }

    #[test]
    fn endpoints_fixed_without_lift() {
        for c in [0.0, 0.03, 0.1] {
            for s in [0.0, 0.5, 1.0] {
                assert_eq!(tone(0.0, c, s), 0.0);
                assert!((tone(1.0, c, s) - 1.0).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn monotonic_for_all_settings() {
        for c in [0.0, 0.02, 0.05, 0.1] {
            for s in [0.0, 0.3, 0.7, 1.0] {
                let mut prev = -1.0;
                for x in grid() {
                    let y = tone(x, c, s);
                    assert!(y >= prev - 1e-12, "c={c} s={s} x={x}");
                    prev = y;
                }
            }
        }
    }

    #[test]
    fn crush_maps_near_black_to_zero() {
        assert_eq!(tone(0.02, 0.03, 0.3), 0.0);
        assert_eq!(tone(0.03, 0.03, 0.3), 0.0);
        assert!(tone(0.05, 0.03, 0.3) > 0.0);
    }

    #[test]
    fn contrast_deepens_shadows_and_keeps_highlights() {
        assert!(tone(0.15, 0.0, 1.0) < 0.15);
        assert!(tone(0.15, 0.0, 1.0) < tone(0.15, 0.0, 0.3));
        assert_eq!(tone(0.6, 0.05, 1.0), 0.6);
    }

    #[test]
    fn continuous_at_knee() {
        let below = tone(KNEE - 1e-7, 0.05, 0.8);
        assert!((below - KNEE).abs() < 1e-5);
    }

    #[test]
    fn lift_matches_linear_gain() {
        assert!((lift_for_backlight(1.0, 1.0) - 1.0).abs() < 1e-12);
        let l = lift_for_backlight(0.6, 1.0);
        assert!((l.powf(DISPLAY_GAMMA) * 0.6 - 1.0).abs() < 1e-9);
        assert!((lift_for_backlight(0.6, 0.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn identity_ramp_roundtrips() {
        let id = identity_ramp();
        assert_eq!(build_ramp(&id, &CurveParams::IDENTITY), id);
    }

    #[test]
    fn ramp_composes_with_original() {
        let mut orig = identity_ramp();
        for v in orig[0].iter_mut() {
            *v /= 2; // a "calibration" that halves red
        }
        let r = build_ramp(&orig, &CurveParams::IDENTITY);
        assert_eq!(r[0][255], 65535 / 2);
        assert_eq!(r[1][255], 65535);
    }

    #[test]
    fn scaled_blends_to_identity() {
        let p = CurveParams {
            black_crush: 0.04,
            shadow_contrast: 0.6,
            lift: 1.3,
        };
        assert_eq!(p.scaled(0.0), CurveParams::IDENTITY);
        assert_eq!(p.scaled(1.0), p);
    }
}
