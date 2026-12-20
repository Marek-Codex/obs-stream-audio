//! Shared dynamics utilities: dB conversion, exponential smoothing coefficients,
//! C¹-continuous soft clipper, ITU-R BS.1770 K-weighting channel filter, and a
//! stereo-linked true 3 ms lookahead peak limiter.

use std::collections::VecDeque;

use super::biquad::{sanitize, Biquad};

pub const MAX_LOOKAHEAD_SAMPLES: usize = 512;
pub const LOOKAHEAD_MS: f32 = 3.0;
/// Control-rate block size (`48 kHz / 16 = 3 kHz`, `0.33 ms`) for smooth,
/// low-CPU dynamics updates with linear per-sample gain interpolation.
pub const CONTROL_BLOCK: usize = 16;

/// Exact fast `10^(db / 20)` via `exp(db * ln(10) / 20)`.
#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    (db * 0.115_129_255_f32).exp()
}

/// Exact fast `10 * log10(mean_sq)` via `log2`.
#[inline]
pub fn lin_sq_to_db(mean_sq: f32) -> f32 {
    3.010_3_f32 * mean_sq.max(1.0e-12).log2()
}

#[inline]
pub fn time_coeff(sample_rate: f32, ms: f32) -> f32 {
    (-1.0 / ((ms.max(0.05) * 0.001) * sample_rate.max(8_000.0))).exp()
}

/// Precomputed sample- and control-block exponential smoothing coefficients.
#[derive(Clone, Copy, Debug, Default)]
pub struct BlockCoeff {
    sample: f32,
    block: f32,
}

impl BlockCoeff {
    #[inline]
    pub fn new(sample_rate: f32, ms: f32) -> Self {
        let sample = time_coeff(sample_rate, ms);
        Self {
            sample,
            block: sample.powi(CONTROL_BLOCK as i32),
        }
    }

    #[inline]
    pub fn for_len(self, n: usize) -> f32 {
        if n == CONTROL_BLOCK {
            self.block
        } else {
            self.sample.powi(n as i32)
        }
    }

    #[inline]
    pub fn smooth(self, current: f32, target: f32, n: usize) -> f32 {
        target + (current - target) * self.for_len(n)
    }

    #[inline]
    pub fn integrate(self, mean_sq: f32, block_sq: f32, n: usize) -> f32 {
        let c = self.for_len(n);
        c * mean_sq + (1.0 - c) * block_sq
    }
}

/// Applies a stereo-linked linear gain ramp across `channels[..][offset..offset + n]`.
#[inline]
pub fn apply_gain_ramp(
    channels: &mut [&mut [f32]],
    offset: usize,
    n: usize,
    start_gain: f32,
    end_gain: f32,
) {
    let gain_step = (end_gain - start_gain) / n as f32;
    for ch in channels.iter_mut() {
        let slice = &mut ch[offset..offset + n];
        let mut g = start_gain;
        for s in slice.iter_mut() {
            g += gain_step;
            *s = sanitize(*s) * g;
        }
    }
}

/// Shared soft-knee downward compressor gain reduction in dB (`<= 0.0`).
#[inline]
pub fn soft_knee_downward_gr_db(input_db: f32, thresh_db: f32, ratio: f32, knee_db: f32) -> f32 {
    let half_knee = knee_db * 0.5;
    let diff = input_db - thresh_db;
    if diff <= -half_knee {
        0.0
    } else if diff >= half_knee {
        (thresh_db + diff / ratio) - input_db
    } else {
        let x = diff + half_knee;
        ((1.0 / ratio - 1.0) * x * x) / (2.0 * knee_db)
    }
}

/// C¹-continuous soft clipper: identity up to `0.90 * ceiling_lin`, then smoothly
/// curves toward `ceiling_lin` with matching value and slope at the knee (zero click).
#[inline]
pub fn soft_clip_c1(s: f32, ceiling_lin: f32) -> f32 {
    let s = sanitize(s);
    if ceiling_lin <= 1.0e-9 {
        return 0.0;
    }
    let abs_s = s.abs();
    let knee = ceiling_lin * 0.90;
    if abs_s <= knee {
        s
    } else {
        let headroom = ceiling_lin - knee;
        let shaped = knee + headroom * ((abs_s - knee) / headroom).tanh();
        s.signum() * shaped.min(ceiling_lin)
    }
}

/// Standard two-stage ITU-R BS.1770-4 K-weighting filter for one audio channel.
pub struct KWeightChannel {
    shelf: Biquad,
    hp: Biquad,
}

impl KWeightChannel {
    pub fn new(sample_rate: f32) -> Self {
        let mut k = Self {
            shelf: Biquad::identity(),
            hp: Biquad::identity(),
        };
        k.set_sample_rate(sample_rate);
        k
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.shelf.set_k_weighting_shelf(sample_rate);
        self.hp.set_k_weighting_highpass(sample_rate);
    }

    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let y = self.shelf.process_sample(x);
        self.hp.process_sample(y)
    }
}

/// Stereo/multichannel-linked true 3 ms lookahead peak limiter with C¹ soft-clip
/// backstop and smooth ceiling tracking.
pub struct LookaheadLimiter {
    sample_rate: f32,
    release_ms: f32,
    lookahead_samples: usize,
    delay_bufs: Vec<Vec<f32>>,
    delay_pos: usize,
    peak_deque: VecDeque<(u64, f32)>,
    sample_counter: u64,
    lim_gain: f32,
    lim_att_coeff: f32,
    lim_rel_coeff: f32,
    ceiling_smooth_lin: f32,
    ceiling_smooth_coeff: f32,
}

impl LookaheadLimiter {
    pub fn new(
        sample_rate: f32,
        num_channels: usize,
        initial_ceiling_db: f32,
        release_ms: f32,
    ) -> Self {
        let n = num_channels.max(1);
        let ceiling_db = sanitize(initial_ceiling_db).clamp(-45.0, -0.1);
        let mut lim = Self {
            sample_rate: 48_000.0,
            release_ms: release_ms.max(5.0),
            lookahead_samples: 144,
            delay_bufs: (0..n).map(|_| vec![0.0; MAX_LOOKAHEAD_SAMPLES]).collect(),
            delay_pos: 0,
            peak_deque: VecDeque::with_capacity(MAX_LOOKAHEAD_SAMPLES + 4),
            sample_counter: 0,
            lim_gain: 1.0,
            lim_att_coeff: 0.0,
            lim_rel_coeff: 0.0,
            ceiling_smooth_lin: db_to_lin(ceiling_db),
            ceiling_smooth_coeff: 0.0,
        };
        lim.set_sample_rate(sample_rate);
        lim
    }

    pub fn ensure_channels(&mut self, num_channels: usize) {
        while self.delay_bufs.len() < num_channels {
            self.delay_bufs.push(vec![0.0; MAX_LOOKAHEAD_SAMPLES]);
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0);
        self.sample_rate = sr;
        let lookahead = ((sr * LOOKAHEAD_MS) / 1000.0).round() as usize;
        self.lookahead_samples = lookahead.clamp(1, MAX_LOOKAHEAD_SAMPLES);
        for buf in &mut self.delay_bufs {
            buf.fill(0.0);
        }
        self.delay_pos = 0;
        self.peak_deque.clear();
        self.sample_counter = 0;
        self.lim_gain = 1.0;

        // Smooth ramp completes cleanly within the 3 ms lookahead window.
        self.lim_att_coeff = time_coeff(sr, LOOKAHEAD_MS / 3.0);
        self.lim_rel_coeff = time_coeff(sr, self.release_ms);
        self.ceiling_smooth_coeff = time_coeff(sr, 15.0);
    }

    #[inline]
    pub fn lookahead_latency_ns(&self) -> u64 {
        ((self.lookahead_samples as u64) * 1_000_000_000) / (self.sample_rate as u64)
    }

    /// Applies stereo-linked 3 ms lookahead limiting in-place enforcing
    /// `target_ceiling_db`. Returns introduced lookahead latency in nanoseconds.
    pub fn process_block(&mut self, channels: &mut [&mut [f32]], target_ceiling_db: f32) -> u64 {
        let num_ch = channels.len();
        if num_ch == 0 {
            return self.lookahead_latency_ns();
        }
        self.ensure_channels(num_ch);
        let frames = channels[0].len();
        if frames == 0 {
            return self.lookahead_latency_ns();
        }

        let ceiling_db = sanitize(target_ceiling_db).clamp(-45.0, -0.1);
        let target_ceiling_lin = db_to_lin(ceiling_db);
        let lookahead = self.lookahead_samples;

        for i in 0..frames {
            self.ceiling_smooth_lin = target_ceiling_lin
                + (self.ceiling_smooth_lin - target_ceiling_lin) * self.ceiling_smooth_coeff;
            // Lowering the ceiling clamps immediately without overshoot; raising glides smoothly.
            let ceiling_lin = self.ceiling_smooth_lin.min(target_ceiling_lin);

            let mut ahead_peak = 0.0_f32;
            for ch in channels.iter().take(num_ch) {
                let a = sanitize(ch[i]).abs();
                if a > ahead_peak {
                    ahead_peak = a;
                }
            }

            let idx_now = self.sample_counter;
            while let Some(&(_, back_peak)) = self.peak_deque.back() {
                if back_peak <= ahead_peak {
                    self.peak_deque.pop_back();
                } else {
                    break;
                }
            }
            self.peak_deque.push_back((idx_now, ahead_peak));
            while let Some(&(front_idx, _)) = self.peak_deque.front() {
                if front_idx + (lookahead as u64) <= idx_now {
                    self.peak_deque.pop_front();
                } else {
                    break;
                }
            }

            let window_max_peak = self.peak_deque.front().map(|p| p.1).unwrap_or(0.0);
            let lim_target = if window_max_peak > ceiling_lin && window_max_peak > 1.0e-9 {
                ceiling_lin / window_max_peak
            } else {
                1.0
            };
            let lim_coeff = if lim_target < self.lim_gain {
                self.lim_att_coeff
            } else {
                self.lim_rel_coeff
            };
            self.lim_gain = lim_target + (self.lim_gain - lim_target) * lim_coeff;

            let pos = self.delay_pos;
            let mut delayed_peak = 0.0_f32;
            for delay_buf in self.delay_bufs.iter().take(num_ch) {
                let a = delay_buf[pos].abs();
                if a > delayed_peak {
                    delayed_peak = a;
                }
            }

            // Guarantee zero overshoot on sudden step transients while preserving stereo linkage.
            let safe_gain = if delayed_peak * self.lim_gain > ceiling_lin && delayed_peak > 1.0e-9 {
                let clamped = ceiling_lin / delayed_peak;
                self.lim_gain = self.lim_gain.min(clamped);
                clamped
            } else {
                self.lim_gain
            };

            for ch_idx in 0..num_ch {
                let incoming = sanitize(channels[ch_idx][i]);
                let delayed = self.delay_bufs[ch_idx][pos];
                self.delay_bufs[ch_idx][pos] = incoming;

                let s = sanitize(delayed) * safe_gain;
                channels[ch_idx][i] = soft_clip_c1(s, ceiling_lin);
            }

            self.delay_pos = if pos + 1 >= lookahead { 0 } else { pos + 1 };
            self.sample_counter = idx_now.wrapping_add(1);
        }

        self.lookahead_latency_ns()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_db_helpers_and_soft_knee_are_accurate() {
        for db in [-60.0_f32, -25.0, -15.0, -10.0, -5.0, -1.5, 0.0, 6.0, 24.0] {
            let expected = 10.0_f32.powf(db / 20.0);
            let actual = db_to_lin(db);
            let rel_err = (actual - expected).abs() / expected;
            assert!(
                rel_err < 1.0e-5,
                "db_to_lin({db}): expected {expected}, got {actual}, rel_err={rel_err}"
            );
        }

        for sq in [1.0e-10_f32, 1.0e-6, 1.0e-3, 0.01, 0.25, 1.0, 4.0] {
            let expected = 10.0_f32 * sq.max(1.0e-12).log10();
            let actual = lin_sq_to_db(sq);
            assert!(
                (actual - expected).abs() < 1.0e-3,
                "lin_sq_to_db({sq}): expected {expected}, got {actual}"
            );
        }

        let mut prev = soft_knee_downward_gr_db(-20.0, -14.0, 3.0, 6.0);
        assert_eq!(prev, 0.0);
        for step in 1..=200 {
            let x = -20.0 + step as f32 * 0.1;
            let gr = soft_knee_downward_gr_db(x, -14.0, 3.0, 6.0);
            assert!(
                gr <= prev + 1.0e-6,
                "non-monotonic GR at x={x}: {gr} > {prev}"
            );
            assert!(
                (gr - prev).abs() < 0.1,
                "discontinuous GR at x={x}: {prev} -> {gr}"
            );
            prev = gr;
        }
    }

    #[test]
    fn block_coeff_matches_exact_sample_decay() {
        let c = BlockCoeff::new(48_000.0, 120.0);
        assert!((c.for_len(CONTROL_BLOCK) - c.sample.powi(CONTROL_BLOCK as i32)).abs() < 1.0e-6);
        assert!((c.for_len(7) - c.sample.powi(7)).abs() < 1.0e-6);
        let integrated = c.integrate(0.25, 0.75, CONTROL_BLOCK);
        let expected = c.for_len(CONTROL_BLOCK) * 0.25 + (1.0 - c.for_len(CONTROL_BLOCK)) * 0.75;
        assert!((integrated - expected).abs() < 1.0e-6);
    }

    #[test]
    fn soft_clip_c1_is_monotonic_and_continuous() {
        for ceiling_db in [-25.0_f32, -15.0, -6.5, -1.5] {
            let ceiling = db_to_lin(ceiling_db);
            let steps = 500;
            let start = ceiling * 0.85;
            let end = ceiling * 1.25;
            let mut prev = soft_clip_c1(start, ceiling);
            let mut max_step = 0.0_f32;
            for i in 1..=steps {
                let x = start + (end - start) * (i as f32 / steps as f32);
                let y = soft_clip_c1(x, ceiling);
                assert!(
                    y >= prev,
                    "ceiling_db={ceiling_db}: non-monotonic soft clip at x={x}: {y} < {prev}"
                );
                assert!(
                    y <= ceiling,
                    "ceiling_db={ceiling_db}: soft clip exceeded ceiling at x={x}: {y} > {ceiling}"
                );
                max_step = max_step.max(y - prev);
                prev = y;
            }
            assert!(
                max_step < ceiling * 0.005,
                "ceiling_db={ceiling_db}: detected discontinuity in soft clip: max_step={max_step}, ceiling={ceiling}"
            );
        }
    }
}
