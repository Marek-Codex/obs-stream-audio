//! Lightweight Music Bed DSP pipeline:
//! 1. Slow K-Weighted (LUFS) Song-to-Song Auto-Leveler (runs pre-EQ so EQ never fights it)
//! 2. Mono-Safe Mid/Side Vocal Pocket EQ (120–150 Hz Side bass mono-izer + center carve)
//! 3. Shared true 3 ms Lookahead Ceiling Limiter (C¹-continuous soft-clip backstop)

use super::biquad::{sanitize, Biquad};
use super::limiter::{
    apply_gain_ramp, db_to_lin, lin_sq_to_db, BlockCoeff, KWeightChannel, LookaheadLimiter,
    CONTROL_BLOCK,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum MusicStyle {
    /// Universal background curve for any genre.
    Natural = 0,
    /// Cozy, softened highs for chill / lo-fi streams.
    Warm = 1,
    /// Deeper center carve to push singers out of your voice while keeping instruments wide.
    Wide = 2,
}

impl MusicStyle {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Natural,
            1 => Self::Warm,
            2 => Self::Wide,
            _ => Self::Natural,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MusicBedParams {
    /// Exact maximum background ceiling in dBFS (`-45.0..=-6.0`, default `-25.0`).
    pub target_level_db: f32,
    /// `0.0..=1.0` macro scaling the Mid/Side vocal pocket and gentle top/bottom rolloffs.
    pub vocal_space: f32,
    pub style: MusicStyle,
    pub auto_level: bool,
}

impl Default for MusicBedParams {
    fn default() -> Self {
        Self {
            target_level_db: -25.0,
            vocal_space: 0.60,
            style: MusicStyle::Natural,
            auto_level: true,
        }
    }
}

struct MidSideEq {
    mid_hpf: Biquad,
    mid_warmth: Biquad,
    mid_pocket: Biquad,
    mid_high: Biquad,
    mid_lpf: Biquad,

    side_hpf: Biquad,
    side_pocket: Biquad,
    side_high: Biquad,
    side_lpf: Biquad,
    side_gain: f32,
}

impl MidSideEq {
    fn new(sample_rate: f32, style: MusicStyle, space: f32) -> Self {
        let mut eq = Self {
            mid_hpf: Biquad::identity(),
            mid_warmth: Biquad::identity(),
            mid_pocket: Biquad::identity(),
            mid_high: Biquad::identity(),
            mid_lpf: Biquad::identity(),
            side_hpf: Biquad::identity(),
            side_pocket: Biquad::identity(),
            side_high: Biquad::identity(),
            side_lpf: Biquad::identity(),
            side_gain: 1.0,
        };
        eq.update(sample_rate, style, space);
        eq
    }

    fn update(&mut self, sample_rate: f32, style: MusicStyle, space: f32) {
        let s = space.clamp(0.0, 1.0);
        let q_bw = std::f32::consts::FRAC_1_SQRT_2;

        match style {
            MusicStyle::Natural => {
                let mid_hpf = 55.0 + 20.0 * s;
                let side_hpf = 120.0 + 25.0 * s;
                self.mid_hpf.set_high_pass(sample_rate, mid_hpf, q_bw);
                self.mid_warmth = Biquad::identity();
                self.mid_pocket
                    .set_peaking(sample_rate, 1_400.0, 0.65, -4.5 * s);
                self.mid_high
                    .set_high_shelf(sample_rate, 10_500.0, q_bw, -3.0 * s);
                self.mid_lpf = Biquad::identity();

                self.side_hpf.set_high_pass(sample_rate, side_hpf, q_bw);
                self.side_pocket
                    .set_peaking(sample_rate, 1_400.0, 0.65, -2.0 * s);
                self.side_high
                    .set_high_shelf(sample_rate, 10_500.0, q_bw, -1.5 * s);
                self.side_lpf = Biquad::identity();
                self.side_gain = 1.0;
            }
            MusicStyle::Warm => {
                let mid_hpf = 50.0 + 20.0 * s;
                let side_hpf = 120.0 + 25.0 * s;
                let lpf = 12_000.0 - 3_500.0 * s;
                self.mid_hpf.set_high_pass(sample_rate, mid_hpf, q_bw);
                self.mid_warmth
                    .set_peaking(sample_rate, 120.0, 0.8, 1.5 * s);
                self.mid_pocket
                    .set_peaking(sample_rate, 1_300.0, 0.65, -5.0 * s);
                self.mid_high
                    .set_high_shelf(sample_rate, 6_500.0, q_bw, -5.5 * s);
                self.mid_lpf.set_low_pass(sample_rate, lpf, q_bw);

                self.side_hpf.set_high_pass(sample_rate, side_hpf, q_bw);
                self.side_pocket
                    .set_peaking(sample_rate, 1_300.0, 0.65, -2.5 * s);
                self.side_high
                    .set_high_shelf(sample_rate, 6_500.0, q_bw, -4.0 * s);
                self.side_lpf.set_low_pass(sample_rate, lpf, q_bw);
                self.side_gain = 1.0;
            }
            MusicStyle::Wide => {
                let mid_hpf = 60.0 + 20.0 * s;
                let side_hpf = 125.0 + 25.0 * s;
                self.mid_hpf.set_high_pass(sample_rate, mid_hpf, q_bw);
                self.mid_warmth = Biquad::identity();
                self.mid_pocket
                    .set_peaking(sample_rate, 1_350.0, 0.65, -7.0 * s);
                self.mid_high
                    .set_high_shelf(sample_rate, 10_000.0, q_bw, -3.5 * s);
                self.mid_lpf = Biquad::identity();

                self.side_hpf.set_high_pass(sample_rate, side_hpf, q_bw);
                self.side_pocket
                    .set_peaking(sample_rate, 1_350.0, 0.70, -2.0 * s);
                self.side_high
                    .set_high_shelf(sample_rate, 10_000.0, q_bw, -1.5 * s);
                self.side_lpf = Biquad::identity();
                self.side_gain = 1.0 + 0.10 * s;
            }
        }
    }

    #[inline]
    fn process_mid(&mut self, mid: f32) -> f32 {
        let y = self.mid_hpf.process_sample(mid);
        let y = self.mid_warmth.process_sample(y);
        let y = self.mid_pocket.process_sample(y);
        let y = self.mid_high.process_sample(y);
        self.mid_lpf.process_sample(y)
    }

    #[inline]
    fn process_side(&mut self, side: f32) -> f32 {
        let y = self.side_hpf.process_sample(side);
        let y = self.side_pocket.process_sample(y);
        let y = self.side_high.process_sample(y);
        self.side_lpf.process_sample(y) * self.side_gain
    }
}

struct MusicLeveler {
    sample_rate: f32,
    k_filters: Vec<KWeightChannel>,
    lufs_mean_sq: f32,
    activity_mean_sq: f32,
    lufs_coeff: BlockCoeff,
    activity_coeff: BlockCoeff,
    level_gain_db: f32,
    last_level_gain: f32,
    level_att: BlockCoeff,
    level_rel: BlockCoeff,
    off_smooth: BlockCoeff,
    hold_samples_max: usize,
    hold_samples_remaining: usize,
    pause_release: BlockCoeff,
    limiter: LookaheadLimiter,
}

impl MusicLeveler {
    fn new(sample_rate: f32, num_channels: usize, initial_target_db: f32) -> Self {
        let n = num_channels.max(1);
        let target_db = sanitize(initial_target_db).clamp(-45.0, -6.0);
        let nominal_db = (target_db + 10.0).clamp(-36.0, 0.0);
        let mut s = Self {
            sample_rate: 48_000.0,
            k_filters: (0..n).map(|_| KWeightChannel::new(sample_rate)).collect(),
            lufs_mean_sq: 0.0,
            activity_mean_sq: 0.0,
            lufs_coeff: BlockCoeff::default(),
            activity_coeff: BlockCoeff::default(),
            level_gain_db: nominal_db,
            last_level_gain: db_to_lin(nominal_db),
            level_att: BlockCoeff::default(),
            level_rel: BlockCoeff::default(),
            off_smooth: BlockCoeff::default(),
            hold_samples_max: 144_000,
            hold_samples_remaining: 0,
            pause_release: BlockCoeff::default(),
            limiter: LookaheadLimiter::new(sample_rate, n, target_db, 80.0),
        };
        s.set_sample_rate(sample_rate);
        s
    }

    fn ensure_channels(&mut self, num_channels: usize) {
        let sr = self.sample_rate;
        while self.k_filters.len() < num_channels {
            self.k_filters.push(KWeightChannel::new(sr));
        }
        self.limiter.ensure_channels(num_channels);
    }

    fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0);
        self.sample_rate = sr;
        for kf in &mut self.k_filters {
            kf.set_sample_rate(sr);
        }

        // Slow musical averaging ignores individual kick/snare beats so drums stay punchy.
        self.lufs_coeff = BlockCoeff::new(sr, 1200.0);
        self.activity_coeff = BlockCoeff::new(sr, 100.0);
        self.level_att = BlockCoeff::new(sr, 350.0);
        self.level_rel = BlockCoeff::new(sr, 2000.0);
        self.off_smooth = BlockCoeff::new(sr, 100.0);
        self.hold_samples_max = ((sr * 3.0).round() as usize).max(1);
        self.hold_samples_remaining = 0;
        self.pause_release = BlockCoeff::new(sr, 8000.0);
        self.lufs_mean_sq = 0.0;
        self.activity_mean_sq = 0.0;

        self.limiter.set_sample_rate(sr);
    }

    fn process_auto_level(
        &mut self,
        channels: &mut [&mut [f32]],
        target_level_db: f32,
        auto_level: bool,
    ) {
        let num_ch = channels.len();
        if num_ch == 0 {
            return;
        }
        self.ensure_channels(num_ch);
        let frames = channels[0].len();
        if frames == 0 {
            return;
        }

        let target_db = sanitize(target_level_db).clamp(-45.0, -6.0);
        let target_lufs = target_db - 8.0;
        let nominal_gain_db = (target_db + 10.0).clamp(-36.0, 0.0);
        let inv_ch = 1.0 / num_ch as f32;

        let mut offset = 0usize;
        while offset < frames {
            let n = (frames - offset).min(CONTROL_BLOCK);
            let inv_n = 1.0 / n as f32;

            if auto_level {
                let mut k_sum_sq = 0.0_f32;
                for ch_idx in 0..num_ch {
                    let kf = &mut self.k_filters[ch_idx];
                    for &sample in &channels[ch_idx][offset..offset + n] {
                        let s = sanitize(sample);
                        let ks = kf.process_sample(s);
                        k_sum_sq += ks * ks;
                    }
                }
                let k_mean_sq = k_sum_sq * inv_ch * inv_n;

                self.activity_mean_sq =
                    self.activity_coeff
                        .integrate(self.activity_mean_sq, k_mean_sq, n);
                self.lufs_mean_sq = self.lufs_coeff.integrate(self.lufs_mean_sq, k_mean_sq, n);

                let lufs = -0.691 + lin_sq_to_db(self.lufs_mean_sq);
                let activity_lufs = -0.691 + lin_sq_to_db(self.activity_mean_sq);

                if activity_lufs > -55.0 && lufs > -55.0 {
                    self.hold_samples_remaining = self.hold_samples_max;
                    let desired_gain_db = (target_lufs - lufs).clamp(-36.0, 10.0);
                    let coeff = if desired_gain_db < self.level_gain_db {
                        self.level_att
                    } else {
                        self.level_rel
                    };
                    self.level_gain_db = coeff.smooth(self.level_gain_db, desired_gain_db, n);
                } else if self.hold_samples_remaining > 0 {
                    self.hold_samples_remaining = self.hold_samples_remaining.saturating_sub(n);
                } else {
                    self.level_gain_db =
                        self.pause_release
                            .smooth(self.level_gain_db, nominal_gain_db, n);
                }
            } else {
                self.level_gain_db *= self.off_smooth.for_len(n);
                self.hold_samples_remaining = 0;
            }

            let target_gain = db_to_lin(self.level_gain_db);
            apply_gain_ramp(
                &mut channels[..num_ch],
                offset,
                n,
                self.last_level_gain,
                target_gain,
            );
            self.last_level_gain = target_gain;
            offset += n;
        }
    }

    fn process_limiter(&mut self, channels: &mut [&mut [f32]], target_level_db: f32) -> u64 {
        let target_db = sanitize(target_level_db).clamp(-45.0, -6.0);
        self.limiter.process_block(channels, target_db)
    }
}

pub struct MusicBedProcessor {
    sample_rate: u32,
    eq: MidSideEq,
    leveler: MusicLeveler,
    smoothed_space: f32,
    last_eq_space: f32,
    last_style: MusicStyle,
}

impl MusicBedProcessor {
    pub fn with_params(sample_rate: u32, num_channels: usize, initial: MusicBedParams) -> Self {
        let sr = sample_rate.max(8_000);
        let space = sanitize(initial.vocal_space).clamp(0.0, 1.0);
        let style = initial.style;
        let target_db = sanitize(initial.target_level_db).clamp(-45.0, -6.0);
        Self {
            sample_rate: sr,
            eq: MidSideEq::new(sr as f32, style, space),
            leveler: MusicLeveler::new(sr as f32, num_channels, target_db),
            smoothed_space: space,
            last_eq_space: space,
            last_style: style,
        }
    }

    #[cfg(test)]
    pub fn new(sample_rate: u32, num_channels: usize) -> Self {
        Self::with_params(sample_rate, num_channels, MusicBedParams::default())
    }

    fn ensure_config(&mut self, sample_rate: u32, num_channels: usize) {
        let sr = sample_rate.max(8_000);
        if sr != self.sample_rate {
            self.sample_rate = sr;
            self.eq
                .update(sr as f32, self.last_style, self.smoothed_space);
            self.leveler.set_sample_rate(sr as f32);
        }
        self.leveler.ensure_channels(num_channels);
    }

    /// Processes audio buffers in-place. Returns the 3 ms lookahead limiter latency in nanoseconds.
    pub fn process(
        &mut self,
        sample_rate: u32,
        channels: &mut [&mut [f32]],
        params: MusicBedParams,
    ) -> u64 {
        let num_ch = channels.len();
        if num_ch == 0 {
            return 0;
        }
        self.ensure_config(sample_rate, num_ch);

        // 1. Slow K-weighted song-to-song auto-leveler BEFORE EQ so Vocal Space never fights it.
        self.leveler
            .process_auto_level(channels, params.target_level_db, params.auto_level);

        let frames = channels[0].len();
        let target_space = sanitize(params.vocal_space).clamp(0.0, 1.0);
        let dt = (frames as f32) / (self.sample_rate.max(1) as f32);
        let alpha = (1.0 - (-dt / 0.030_f32).exp()).clamp(0.0, 1.0);
        self.smoothed_space += (target_space - self.smoothed_space) * alpha;
        if (target_space - self.smoothed_space).abs() < 0.001 {
            self.smoothed_space = target_space;
        }

        let s = self.smoothed_space;
        let style = params.style;
        if (s - self.last_eq_space).abs() > 0.0005 || style != self.last_style {
            self.eq.update(self.sample_rate as f32, style, s);
            self.last_eq_space = s;
            self.last_style = style;
        }

        // 2. Mono-safe Mid/Side Vocal Pocket EQ (crossfades cleanly to exact bypass at 0%).
        let frames = channels[0].len();
        let mix = if s < 0.05 {
            (s / 0.05).clamp(0.0, 1.0)
        } else {
            1.0
        };

        if num_ch >= 2 {
            for i in 0..frames {
                let dry_l = sanitize(channels[0][i]);
                let dry_r = sanitize(channels[1][i]);
                let mid = 0.5 * (dry_l + dry_r);
                let side = 0.5 * (dry_l - dry_r);
                let wet_mid = self.eq.process_mid(mid);
                let wet_side = self.eq.process_side(side);
                let wet_l = wet_mid + wet_side;
                let wet_r = wet_mid - wet_side;
                if mix >= 1.0 {
                    channels[0][i] = sanitize(wet_l);
                    channels[1][i] = sanitize(wet_r);
                } else if mix > 0.0 {
                    channels[0][i] = sanitize(dry_l + (wet_l - dry_l) * mix);
                    channels[1][i] = sanitize(dry_r + (wet_r - dry_r) * mix);
                } else {
                    channels[0][i] = dry_l;
                    channels[1][i] = dry_r;
                }
            }
            for ch in channels.iter_mut().skip(2) {
                for sample in ch.iter_mut() {
                    *sample = sanitize(*sample);
                }
            }
        } else {
            for sample in channels[0].iter_mut().take(frames) {
                let dry = sanitize(*sample);
                let wet = self.eq.process_mid(dry);
                if mix >= 1.0 {
                    *sample = sanitize(wet);
                } else if mix > 0.0 {
                    *sample = sanitize(dry + (wet - dry) * mix);
                } else {
                    *sample = dry;
                }
            }
        }

        // 3. True 3 ms lookahead ceiling limiter with C¹ soft-clip backstop.
        self.leveler
            .process_limiter(channels, params.target_level_db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn sine_wave(sr: u32, freq_hz: f32, amp: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (2.0 * PI * freq_hz * i as f32 / sr as f32).sin())
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    fn db(val: f32) -> f32 {
        20.0 * val.max(1.0e-9).log10()
    }

    #[test]
    fn ceiling_strictly_enforced_at_target_level() {
        let sr = 48_000;
        let max_allowed = db_to_lin(-24.9);

        for auto_level in [true, false] {
            let params = MusicBedParams {
                target_level_db: -25.0,
                vocal_space: 0.6,
                style: MusicStyle::Natural,
                auto_level,
            };
            let mut proc = MusicBedProcessor::with_params(sr, 2, params);
            let mut l = sine_wave(sr, 440.0, 1.0, sr as usize * 2);
            let mut r = sine_wave(sr, 550.0, 1.0, sr as usize * 2);

            for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                let lat = proc.process(sr, &mut chs, params);
                assert_eq!(lat, 3_000_000);
            }

            let peak = l
                .iter()
                .chain(r.iter())
                .fold(0.0_f32, |m, &x| m.max(x.abs()));
            assert!(
                peak <= max_allowed,
                "auto_level={auto_level}: expected peak <= {max_allowed:.5} (-24.9 dBFS), got {peak:.5} ({:.2} dBFS)",
                db(peak)
            );
        }
    }

    #[test]
    fn song_to_song_auto_leveler_evens_out_loud_and_quiet_tracks_not_silence() {
        let sr = 48_000;
        let params = MusicBedParams {
            target_level_db: -25.0,
            vocal_space: 0.0,
            style: MusicStyle::Natural,
            auto_level: true,
        };

        let mut proc_loud = MusicBedProcessor::with_params(sr, 2, params);
        let loud_amp = db_to_lin(-8.0) * std::f32::consts::SQRT_2;
        let mut ll = sine_wave(sr, 440.0, loud_amp, sr as usize * 6);
        let mut lr = ll.clone();
        for (cl, cr) in ll.chunks_mut(1024).zip(lr.chunks_mut(1024)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_loud.process(sr, &mut chs, params);
        }
        let loud_out_db = db(rms(&ll[sr as usize * 5..]));

        let mut proc_quiet = MusicBedProcessor::with_params(sr, 2, params);
        let quiet_amp = db_to_lin(-36.0) * std::f32::consts::SQRT_2;
        let mut ql = sine_wave(sr, 440.0, quiet_amp, sr as usize * 10);
        let mut qr = ql.clone();
        for (cl, cr) in ql.chunks_mut(1024).zip(qr.chunks_mut(1024)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_quiet.process(sr, &mut chs, params);
        }
        let quiet_out_db = db(rms(&ql[sr as usize * 9..]));

        let diff = (loud_out_db - quiet_out_db).abs();
        assert!(
            diff < 3.5,
            "expected loud ({loud_out_db:.2} dBFS) and quiet ({quiet_out_db:.2} dBFS) tracks within 3.5 dB, got {diff:.2} dB"
        );
        assert!(
            loud_out_db < -25.0 && loud_out_db > -38.0,
            "expected leveled music sitting cleanly below -25 dBFS (~-33 LUFS), got {loud_out_db:.2} dBFS"
        );

        let mut proc_sil = MusicBedProcessor::with_params(sr, 2, params);
        let sil_amp = db_to_lin(-65.0) * std::f32::consts::SQRT_2;
        let mut sl = sine_wave(sr, 440.0, sil_amp, sr as usize * 4);
        let mut sr_ch = sl.clone();
        let in_sil_db = db(rms(&sl[sr as usize * 3..]));
        for (cl, cr) in sl.chunks_mut(1024).zip(sr_ch.chunks_mut(1024)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_sil.process(sr, &mut chs, params);
        }
        let out_sil_db = db(rms(&sl[sr as usize * 3..]));
        assert!(
            out_sil_db <= in_sil_db + 0.5,
            "expected silence unboosted: in={in_sil_db:.2} dBFS, out={out_sil_db:.2} dBFS"
        );
    }

    #[test]
    fn vocal_space_does_not_cause_auto_level_to_boost_bass() {
        let sr = 48_000;
        let len = sr as usize * 6;
        let make_track = || -> (Vec<f32>, Vec<f32>) {
            let l: Vec<f32> = (0..len)
                .map(|i| {
                    let t = i as f32 / sr as f32;
                    0.12 * (2.0 * PI * 100.0 * t).sin() + 0.25 * (2.0 * PI * 1_400.0 * t).sin()
                })
                .collect();
            (l.clone(), l)
        };

        let measure_bass = |space: f32| -> f32 {
            let (mut l, mut r) = make_track();
            let params = MusicBedParams {
                target_level_db: -25.0,
                vocal_space: space,
                style: MusicStyle::Wide,
                auto_level: true,
            };
            let mut proc = MusicBedProcessor::with_params(sr, 2, params);
            for (cl, cr) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            let tail = &l[sr as usize * 5..];
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            for (i, &s) in tail.iter().enumerate() {
                let ang = 2.0 * std::f64::consts::PI * 100.0 * i as f64 / sr as f64;
                re += s as f64 * ang.cos();
                im += s as f64 * ang.sin();
            }
            let mag = (re * re + im * im).sqrt() * 2.0 / tail.len() as f64;
            db(mag as f32)
        };

        let bass_0 = measure_bass(0.0);
        let bass_100 = measure_bass(1.0);
        assert!(
            bass_100 <= bass_0 + 0.3,
            "Vocal Space should NOT make Auto-Level boost bass: 0%={bass_0:.2} dB, 100%={bass_100:.2} dB"
        );
    }

    #[test]
    fn mid_side_vocal_pocket_carves_center_deeper_than_sides() {
        let sr = 48_000;
        let measure_ms = |style: MusicStyle, side_signal: bool| -> f32 {
            let params = MusicBedParams {
                target_level_db: -6.0,
                vocal_space: 1.0,
                style,
                auto_level: false,
            };
            let mut proc = MusicBedProcessor::with_params(sr, 2, params);
            let mut l = sine_wave(sr, 1_400.0, 0.1, sr as usize);
            let mut r = if side_signal {
                l.iter().map(|&x| -x).collect()
            } else {
                l.clone()
            };
            let in_rms = rms(&l[24_000..]);
            for (cl, cr) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            db(rms(&l[24_000..]) / in_rms)
        };

        let nat_mid = measure_ms(MusicStyle::Natural, false);
        let nat_side = measure_ms(MusicStyle::Natural, true);
        assert!(
            nat_mid < nat_side - 2.0,
            "Natural: expected center ({nat_mid:.2} dB) carved > 2 dB deeper than side ({nat_side:.2} dB)"
        );

        let wide_mid = measure_ms(MusicStyle::Wide, false);
        let wide_side = measure_ms(MusicStyle::Wide, true);
        assert!(
            wide_mid < wide_side - 4.5,
            "Wide: expected center ({wide_mid:.2} dB) carved > 4.5 dB deeper than side ({wide_side:.2} dB)"
        );
    }

    #[test]
    fn side_bass_monoizer_tightens_stereo_lows() {
        let sr = 48_000;
        let measure_70 = |side_signal: bool| -> f32 {
            let params = MusicBedParams {
                target_level_db: -6.0,
                vocal_space: 1.0,
                style: MusicStyle::Natural,
                auto_level: false,
            };
            let mut proc = MusicBedProcessor::with_params(sr, 2, params);
            let mut l = sine_wave(sr, 70.0, 0.1, sr as usize);
            let mut r = if side_signal {
                l.iter().map(|&x| -x).collect()
            } else {
                l.clone()
            };
            let in_rms = rms(&l[24_000..]);
            for (cl, cr) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            db(rms(&l[24_000..]) / in_rms)
        };

        let mid_70 = measure_70(false);
        let side_70 = measure_70(true);
        assert!(
            side_70 < mid_70 - 4.0,
            "expected Side 70 Hz ({side_70:.2} dB) attenuated > 4 dB more than Mid 70 Hz ({mid_70:.2} dB)"
        );
    }

    #[test]
    fn warm_softens_treble_and_zero_vocal_space_is_transparent() {
        let sr = 48_000;
        let measure_10k = |style: MusicStyle, space: f32| -> f32 {
            let params = MusicBedParams {
                target_level_db: -6.0,
                vocal_space: space,
                style,
                auto_level: false,
            };
            let mut proc = MusicBedProcessor::with_params(sr, 2, params);
            let mut l = sine_wave(sr, 10_000.0, 0.1, sr as usize);
            let mut r = l.clone();
            let in_rms = rms(&l[24_000..]);
            for (cl, cr) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            db(rms(&l[24_000..]) / in_rms)
        };

        let nat_10k = measure_10k(MusicStyle::Natural, 1.0);
        let warm_10k = measure_10k(MusicStyle::Warm, 1.0);
        assert!(
            warm_10k < nat_10k - 2.5,
            "expected Warm 10 kHz ({warm_10k:.2} dB) softer than Natural ({nat_10k:.2} dB)"
        );

        let bypass_10k = measure_10k(MusicStyle::Natural, 0.0);
        assert!(
            bypass_10k.abs() < 0.1,
            "expected Vocal Space 0% transparent (< 0.1 dB), got {bypass_10k:.3} dB"
        );
    }

    #[test]
    fn hostile_inputs_and_rapid_toggles_stay_finite_and_bounded() {
        let sr = 48_000;
        let mut proc = MusicBedProcessor::new(sr, 2);
        let styles = [MusicStyle::Natural, MusicStyle::Warm, MusicStyle::Wide];

        for i in 0..40 {
            let mut l = vec![0.3; 256];
            let mut r = vec![-0.3; 256];
            l[0] = f32::NAN;
            l[1] = f32::INFINITY;
            r[2] = f32::NEG_INFINITY;
            l[3] = 1.0e20;
            r[4] = -1.0e20;
            let params = MusicBedParams {
                target_level_db: if i % 2 == 0 { -25.0 } else { -12.0 },
                vocal_space: if i % 2 == 0 { 0.0 } else { 1.0 },
                style: styles[i % styles.len()],
                auto_level: i % 3 == 0,
            };
            let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
            proc.process(sr, &mut chs, params);
            for &s in chs[0].iter().chain(chs[1].iter()) {
                assert!(s.is_finite(), "non-finite sample on iter {i}");
                assert!(s.abs() <= 0.26, "sample escaped ceiling on iter {i}: {s}");
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_realtime_factor() {
        let sr = 48_000;
        let mut proc = MusicBedProcessor::new(sr, 2);
        let params = MusicBedParams::default();
        let mut l = sine_wave(sr, 220.0, 0.35, sr as usize);
        let mut r = sine_wave(sr, 330.0, 0.30, sr as usize);

        let start = std::time::Instant::now();
        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let elapsed = start.elapsed();
        println!(
            "Music Bed 1.0s 48 kHz stereo (full DSP): {:.3} ms ({:.3}% of 1 core)",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 100.0
        );
        assert!(
            elapsed.as_millis() < 5,
            "real-time factor too high: {elapsed:?}"
        );
    }

    #[test]
    fn vocal_space_smoothing_is_invariant_to_buffer_size() {
        let sr = 48_000;
        let run = |block: usize, blocks: usize| {
            let mut proc = MusicBedProcessor::new(sr, 2);
            let mut p = MusicBedParams {
                vocal_space: 0.0,
                ..Default::default()
            };
            let mut l = vec![0.0_f32; block];
            let mut r = vec![0.0_f32; block];
            for _ in 0..40 {
                let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
                proc.process(sr, &mut chs, p);
            }
            p.vocal_space = 1.0;
            for _ in 0..blocks {
                let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
                proc.process(sr, &mut chs, p);
            }
            proc.smoothed_space
        };
        // Same elapsed audio time: 2,304 samples = 48 ms.
        let small = run(288, 8);
        let large = run(768, 3);
        assert!(
            (small - large).abs() < 0.005,
            "smoothing diverged across block sizes: small={small}, large={large}"
        );
        assert!(small > 0.70 && small < 0.90, "unexpected 48ms value: {small}");
    }
}
