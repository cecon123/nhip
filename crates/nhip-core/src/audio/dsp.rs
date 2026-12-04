//! Equalizer filters and the peak limiter.

use crate::mechanics::{EqKind, EQ_BANDS, EQ_Q};

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z: [[f32; 2]; 2],
}

impl Biquad {
    /// Coefficients from the Audio EQ Cookbook (Robert Bristow-Johnson).
    fn design(kind: EqKind, hz: f32, gain_db: f32, rate: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * (hz.min(rate * 0.45)) / rate;
        let (sn, cs) = w.sin_cos();
        let (b0, b1, b2, a0, a1, a2);
        match kind {
            EqKind::Peaking => {
                let alpha = sn / (2.0 * EQ_Q);
                b0 = 1.0 + alpha * a;
                b1 = -2.0 * cs;
                b2 = 1.0 - alpha * a;
                a0 = 1.0 + alpha / a;
                a1 = -2.0 * cs;
                a2 = 1.0 - alpha / a;
            }
            EqKind::LowShelf => {
                let alpha = sn / 2.0 * std::f32::consts::SQRT_2;
                let s = 2.0 * a.sqrt() * alpha;
                b0 = a * ((a + 1.0) - (a - 1.0) * cs + s);
                b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cs);
                b2 = a * ((a + 1.0) - (a - 1.0) * cs - s);
                a0 = (a + 1.0) + (a - 1.0) * cs + s;
                a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cs);
                a2 = (a + 1.0) + (a - 1.0) * cs - s;
            }
            EqKind::HighShelf => {
                let alpha = sn / 2.0 * std::f32::consts::SQRT_2;
                let s = 2.0 * a.sqrt() * alpha;
                b0 = a * ((a + 1.0) + (a - 1.0) * cs + s);
                b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cs);
                b2 = a * ((a + 1.0) + (a - 1.0) * cs - s);
                a0 = (a + 1.0) - (a - 1.0) * cs + s;
                a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cs);
                a2 = (a + 1.0) - (a - 1.0) * cs - s;
            }
        }
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z: [[0.0; 2]; 2],
        }
    }

    /// Processes an entire interleaved stereo block in-place with coefficients and state in registers.
    fn process_stereo_block(&mut self, stereo: &mut [f32]) {
        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let (mut z0l, mut z1l) = (self.z[0][0], self.z[0][1]);
        let (mut z0r, mut z1r) = (self.z[1][0], self.z[1][1]);
        for frame in stereo.chunks_exact_mut(2) {
            let xl = frame[0];
            let yl = b0 * xl + z0l;
            z0l = b1 * xl - a1 * yl + z1l;
            z1l = b2 * xl - a2 * yl;
            frame[0] = yl;

            let xr = frame[1];
            let yr = b0 * xr + z0r;
            z0r = b1 * xr - a1 * yr + z1r;
            z1r = b2 * xr - a2 * yr;
            frame[1] = yr;
        }
        // Flush subnormal tails after silence so CPU never hits denormal slow paths.
        let flush = |v: f32| if v.abs() < 1e-20 { 0.0 } else { v };
        self.z = [[flush(z0l), flush(z1l)], [flush(z0r), flush(z1r)]];
    }
}

pub struct Equalizer {
    bands: [Biquad; 6],
    active_mask: u8,
}

impl Equalizer {
    pub fn new() -> Self {
        Self {
            bands: [Biquad::default(); 6],
            active_mask: 0,
        }
    }

    pub fn configure(&mut self, enabled: bool, gains: &[f32; 6], rate: f32) {
        if !enabled {
            self.active_mask = 0;
            for b in &mut self.bands {
                b.z = [[0.0; 2]; 2];
            }
            return;
        }
        let mut mask = 0u8;
        for (i, (band, &g)) in EQ_BANDS.iter().zip(gains).enumerate() {
            if g.abs() > 0.01 {
                mask |= 1 << i;
                let prev_z = self.bands[i].z;
                let mut next = Biquad::design(band.kind, band.hz, g, rate);
                next.z = prev_z;
                self.bands[i] = next;
            } else {
                self.bands[i].z = [[0.0; 2]; 2];
            }
        }
        self.active_mask = mask;
    }

    pub fn process(&mut self, stereo: &mut [f32]) {
        let mut mask = self.active_mask;
        if mask == 0 {
            return;
        }
        while mask != 0 {
            let idx = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            self.bands[idx].process_stereo_block(stereo);
        }
    }
}

/// Keeps the signal under full scale after boosts: reacts at once, recovers slowly.
pub struct Limiter {
    gain: f32,
    release: f32,
}

impl Limiter {
    pub fn new(rate: f32) -> Self {
        Self { gain: 1.0, release: (-1.0 / (0.15 * rate)).exp() }
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.release = (-1.0 / (0.15 * rate)).exp();
    }

    pub fn process(&mut self, stereo: &mut [f32]) {
        const CEILING: f32 = 0.97;
        for frame in stereo.chunks_exact_mut(2) {
            let peak = frame[0].abs().max(frame[1].abs());
            let wanted = if peak * self.gain > CEILING { CEILING / peak } else { 1.0 };
            self.gain = if wanted < self.gain {
                wanted
            } else {
                wanted + (self.gain - wanted) * self.release
            };
            frame[0] *= self.gain;
            frame[1] *= self.gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_gain(gains: [f32; 6], hz: f32) -> f32 {
        let rate = 48000.0;
        let mut eq = Equalizer::new();
        eq.configure(true, &gains, rate);
        let mut buf = vec![0f32; 96000];
        for (i, f) in buf.chunks_exact_mut(2).enumerate() {
            let s = (2.0 * std::f32::consts::PI * hz * i as f32 / rate).sin() * 0.1;
            f[0] = s;
            f[1] = s;
        }
        let rms = |b: &[f32]| (b.iter().map(|x| x * x).sum::<f32>() / b.len() as f32).sqrt();
        let before = rms(&buf[48000..]);
        eq.process(&mut buf);
        20.0 * (rms(&buf[48000..]) / before).log10()
    }

    #[test]
    fn peaking_band_boosts_its_frequency_by_the_set_amount() {
        let g = sine_gain([0.0, 0.0, 0.0, 6.0, 0.0, 0.0], 1000.0);
        assert!((g - 6.0).abs() < 0.3, "got {g}");
    }

    #[test]
    fn low_shelf_leaves_highs_alone() {
        let g = sine_gain([6.0, 0.0, 0.0, 0.0, 0.0, 0.0], 8000.0);
        assert!(g.abs() < 0.3, "got {g}");
    }

    #[test]
    fn limiter_keeps_peaks_below_full_scale() {
        let mut l = Limiter::new(48000.0);
        let mut buf = vec![1.8f32; 4800];
        l.process(&mut buf);
        assert!(buf.iter().all(|s| s.abs() <= 0.971));
    }
}
