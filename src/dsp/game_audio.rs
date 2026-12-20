//! Dedicated Game Audio DSP pipeline (replaces stock OBS Upward Compressor + Limiter):
//! 1. Optional Static Sound Profile EQ (exact bypass when Transparent)
//! 2. 100% Stereo-Linked Noise-Floor-Gated Upward Compressor (lifts quiet footsteps without
//!    pumping silence, preserving ILD/ITD directional imaging & distance ordering) +
//!    Smooth 20 ms RMS Downward Peak Tamer (prevents brickwall ducking after explosions)
//! 3. Fast-Recovery (`55 ms`) Shared true 3 ms Lookahead Limiter (default `-15.0 dB`)

use super::biquad::{sanitize, Biquad};
use super::limiter::{
    apply_gain_ramp, db_to_lin, lin_sq_to_db, soft_knee_downward_gr_db, BlockCoeff,
    LookaheadLimiter, CONTROL_BLOCK,
};

const DEFAULT_MAX_LEVEL_DB: f32 = -15.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum GameProfile {
    /// Zero EQ coloration — pure stereo-linked dynamics only.
    Transparent = 0,
    /// Cuts sub-bass/explosion mud and adds gentle footstep clarity around 2.8 kHz.
    Footsteps = 1,
    /// Keeps sub-bass warm while gently softening harsh gunfire highs.
    Cinematic = 2,
}

impl GameProfile {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Transparent,
            1 => Self::Footsteps,
            2 => Self::Cinematic,
            _ => Self::Transparent,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GameAudioParams {
    /// Maximum game audio ceiling in dBFS (`-36.0..=-0.5`, default `-15.0`).
    pub max_level_db: f32,
    /// `0.0..=1.0` gated upward compression lifting quiet details like footsteps.
    pub quiet_boost: f32,
    pub profile: GameProfile,
    /// Soft-knee downward peak tamer smoothing explosions before the ceiling limiter.
    pub smooth_loud_peaks: bool,
}

impl Default for GameAudioParams {
    fn default() -> Self {
        Self {
            max_level_db: DEFAULT_MAX_LEVEL_DB,
            quiet_boost: 0.50,
            profile: GameProfile::Transparent,
            smooth_loud_peaks: true,
        }
    }
}

struct GameEqChannel {
    hpf: Biquad,
    band1: Biquad,
    band2: Biquad,
}

impl GameEqChannel {
    fn new() -> Self {
        Self {
            hpf: Biquad::identity(),
            band1: Biquad::identity(),
            band2: Biquad::identity(),
        }
    }

    fn update(&mut self, sample_rate: f32, profile: GameProfile) {
        let q_bw = std::f32::consts::FRAC_1_SQRT_2;
        match profile {
            GameProfile::Transparent => {
                self.hpf = Biquad::identity();
                self.band1 = Biquad::identity();
                self.band2 = Biquad::identity();
            }
            GameProfile::Footsteps => {
                self.hpf.set_high_pass(sample_rate, 65.0, q_bw);
                self.band1.set_peaking(sample_rate, 180.0, 0.8, -2.0);
                self.band2.set_peaking(sample_rate, 2_800.0, 0.9, 2.5);
            }
            GameProfile::Cinematic => {
                self.hpf.set_high_pass(sample_rate, 40.0, q_bw);
                self.band1 = Biquad::identity();
                self.band2.set_peaking(sample_rate, 5_500.0, 0.9, -2.0);
            }
        }
    }

    #[inline]
    fn process_sample(&mut self, x: f32) -> f32 {
        let y = self.hpf.process_sample(x);
        let y = self.band1.process_sample(y);
        sanitize(self.band2.process_sample(y))
    }
}

pub struct GameAudioProcessor {
    sample_rate: f32,
    eq_channels: Vec<GameEqChannel>,
    last_profile: GameProfile,

    rms_sq: f32,
    rms_coeff: BlockCoeff,
    env_db: f32,
    env_att: BlockCoeff,
    env_rel: BlockCoeff,

    dyn_gain_db: f32,
    dyn_smooth: BlockCoeff,
    last_dyn_gain: f32,

    limiter: LookaheadLimiter,
}

impl GameAudioProcessor {
    pub fn with_params(sample_rate: u32, num_channels: usize, initial: GameAudioParams) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let ch = num_channels.max(1);
        let profile = initial.profile;
        let max_db = sanitize(initial.max_level_db).clamp(-36.0, -0.5);

        let mut eq_channels: Vec<GameEqChannel> = (0..ch).map(|_| GameEqChannel::new()).collect();
        for eq in &mut eq_channels {
            eq.update(sr, profile);
        }
        let mut p = Self {
            sample_rate: 48_000.0,
            eq_channels,
            last_profile: profile,
            rms_sq: 0.0,
            rms_coeff: BlockCoeff::default(),
            env_db: -80.0,
            env_att: BlockCoeff::default(),
            env_rel: BlockCoeff::default(),
            dyn_gain_db: 0.0,
            dyn_smooth: BlockCoeff::default(),
            last_dyn_gain: 1.0,
            // Fast 55 ms recovery keeps game ambience/footsteps clear immediately after gunshots.
            limiter: LookaheadLimiter::new(sr, ch, max_db, 55.0),
        };
        p.set_sample_rate(sr);
        p
    }

    #[cfg(test)]
    pub fn new(sample_rate: u32, num_channels: usize) -> Self {
        Self::with_params(sample_rate, num_channels, GameAudioParams::default())
    }

    fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0);
        self.sample_rate = sr;
        for eq in &mut self.eq_channels {
            eq.update(sr, self.last_profile);
        }
        self.rms_sq = 0.0;
        self.rms_coeff = BlockCoeff::new(sr, 20.0);
        self.env_db = -80.0;
        self.env_att = BlockCoeff::new(sr, 15.0);
        self.env_rel = BlockCoeff::new(sr, 180.0);
        self.dyn_gain_db = 0.0;
        self.dyn_smooth = BlockCoeff::new(sr, 10.0);
        self.last_dyn_gain = 1.0;
        self.limiter.set_sample_rate(sr);
    }

    fn ensure_config(&mut self, sample_rate: u32, num_channels: usize) {
        let sr = sample_rate.max(8_000) as f32;
        if (sr - self.sample_rate).abs() > 0.5 {
            self.set_sample_rate(sr);
        }
        while self.eq_channels.len() < num_channels {
            let mut eq = GameEqChannel::new();
            eq.update(sr, self.last_profile);
            self.eq_channels.push(eq);
        }
        self.limiter.ensure_channels(num_channels);
    }

    /// Computes noise-floor-gated soft-knee upward boost in dB (>= 0.0).
    /// Preserves distance ordering (`slope < 1.0`, so quieter sounds never surpass louder ones)
    /// and smoothly fades out between `-50 dBFS` and `-60 dBFS` so menu silence stays silent.
    #[inline]
    fn upward_boost_db(env_db: f32, up_thresh_db: f32, quiet_boost: f32) -> f32 {
        let b = quiet_boost.clamp(0.0, 1.0);
        if b <= 0.0 {
            return 0.0;
        }
        let slope = 0.55 * b;
        let max_boost_db = 14.0 * b;
        const KNEE_DB: f32 = 6.0;
        const HALF_KNEE: f32 = KNEE_DB * 0.5;

        let below = up_thresh_db - env_db;
        let raw_boost = if below <= -HALF_KNEE {
            0.0
        } else if below >= HALF_KNEE {
            (below * slope).min(max_boost_db)
        } else {
            let x = below + HALF_KNEE;
            ((slope * x * x) / (2.0 * KNEE_DB)).min(max_boost_db)
        };

        // C¹ smoothstep noise-floor gate: 0.0 at <= -60 dBFS, 1.0 at >= -50 dBFS.
        let t = ((env_db + 60.0) / 10.0).clamp(0.0, 1.0);
        let gate_factor = t * t * (3.0 - 2.0 * t);
        raw_boost * gate_factor
    }

    /// Processes audio buffers in-place. Returns the 3 ms lookahead limiter latency in nanoseconds.
    pub fn process(
        &mut self,
        sample_rate: u32,
        channels: &mut [&mut [f32]],
        params: GameAudioParams,
    ) -> u64 {
        let num_ch = channels.len();
        if num_ch == 0 {
            return 0;
        }
        self.ensure_config(sample_rate, num_ch);
        let frames = channels[0].len();
        if frames == 0 {
            return self.limiter.lookahead_latency_ns();
        }

        // 1. Optional static Sound Profile EQ (exact bypass when Transparent).
        if params.profile != self.last_profile {
            for eq in &mut self.eq_channels[..num_ch] {
                eq.update(self.sample_rate, params.profile);
            }
            self.last_profile = params.profile;
        }

        if params.profile != GameProfile::Transparent {
            for (ch_idx, buf) in channels.iter_mut().enumerate() {
                let eq = &mut self.eq_channels[ch_idx];
                for sample in buf.iter_mut() {
                    *sample = eq.process_sample(*sample);
                }
            }
        }

        // 2. 100% stereo-linked gated upward compressor + smooth downward peak tamer.
        let max_level_db = sanitize(params.max_level_db).clamp(-36.0, -0.5);
        let quiet_boost = sanitize(params.quiet_boost).clamp(0.0, 1.0);
        let down_thresh_db = (max_level_db - 4.0).clamp(-34.0, -10.0);
        let up_thresh_db = (-22.0_f32).min(down_thresh_db - 4.0).max(-42.0);
        let inv_ch = 1.0 / num_ch as f32;

        let mut offset = 0usize;
        while offset < frames {
            let n = (frames - offset).min(CONTROL_BLOCK);
            let inv_n = 1.0 / n as f32;

            let mut sum_sq = 0.0_f32;
            for ch in channels.iter().take(num_ch) {
                for &sample in &ch[offset..offset + n] {
                    let s = sanitize(sample);
                    sum_sq += s * s;
                }
            }
            let mean_sq = sum_sq * inv_ch * inv_n;

            self.rms_sq = self.rms_coeff.integrate(self.rms_sq, mean_sq, n);
            let rms_db = lin_sq_to_db(self.rms_sq).max(-80.0);

            let env_coeff = if rms_db > self.env_db {
                self.env_att
            } else {
                self.env_rel
            };
            self.env_db = env_coeff.smooth(self.env_db, rms_db, n);

            let boost_db = Self::upward_boost_db(self.env_db, up_thresh_db, quiet_boost);
            let down_gr_db = if params.smooth_loud_peaks {
                soft_knee_downward_gr_db(self.env_db, down_thresh_db, 3.5, 6.0)
            } else {
                0.0
            };
            let target_dyn_db = boost_db + down_gr_db;
            self.dyn_gain_db = self.dyn_smooth.smooth(self.dyn_gain_db, target_dyn_db, n);

            let target_dyn_gain = db_to_lin(self.dyn_gain_db);
            apply_gain_ramp(
                &mut channels[..num_ch],
                offset,
                n,
                self.last_dyn_gain,
                target_dyn_gain,
            );
            self.last_dyn_gain = target_dyn_gain;
            offset += n;
        }

        // 3. Fast-recovery shared 3 ms lookahead limiter enforcing Max Level strictly.
        self.limiter.process_block(channels, max_level_db)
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
    fn upward_compression_lifts_footsteps_without_boosting_silence() {
        let sr = 48_000;
        let run_level = |in_db: f32, quiet_boost: f32| -> (f32, f32) {
            let params = GameAudioParams {
                max_level_db: -15.0,
                quiet_boost,
                profile: GameProfile::Transparent,
                smooth_loud_peaks: true,
            };
            let mut proc = GameAudioProcessor::with_params(sr, 2, params);
            let amp = db_to_lin(in_db) * std::f32::consts::SQRT_2;
            let mut l = sine_wave(sr, 2_000.0, amp, sr as usize * 3);
            let mut r = l.clone();
            let in_rms = rms(&l[sr as usize * 2..]);
            for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            let out_rms = rms(&l[sr as usize * 2..]);
            (db(out_rms), db(out_rms / in_rms))
        };

        let (far_50_db, far_50_gain) = run_level(-45.0, 0.5);
        assert!(
            far_50_gain > 4.5,
            "expected -45 dBFS footsteps lifted > 4.5 dB at 50% Quiet Boost, got {far_50_gain:.2} dB"
        );

        let (_far_100_db, far_100_gain) = run_level(-45.0, 1.0);
        assert!(
            far_100_gain > 9.5,
            "expected -45 dBFS footsteps lifted > 9.5 dB at 100% Quiet Boost, got {far_100_gain:.2} dB"
        );

        let (near_50_db, _near_50_gain) = run_level(-33.0, 0.5);
        assert!(
            near_50_db > far_50_db + 5.0,
            "expected distance ordering preserved: near ({near_50_db:.2}) > far ({far_50_db:.2})"
        );

        let (_sil_db, sil_gain) = run_level(-65.0, 1.0);
        assert!(
            sil_gain.abs() < 0.25,
            "expected -65 dBFS silence unboosted (< 0.25 dB), got {sil_gain:.3} dB"
        );
    }

    #[test]
    fn stereo_imaging_is_preserved_for_panned_footsteps() {
        let sr = 48_000;
        let mut proc = GameAudioProcessor::new(sr, 2);
        let params = GameAudioParams::default();
        let mut l = sine_wave(
            sr,
            2_200.0,
            db_to_lin(-40.0) * std::f32::consts::SQRT_2,
            sr as usize * 2,
        );
        let mut r = sine_wave(
            sr,
            2_200.0,
            db_to_lin(-48.0) * std::f32::consts::SQRT_2,
            sr as usize * 2,
        );
        let expected_pan_db = db(rms(&l[sr as usize..]) / rms(&r[sr as usize..]));

        for (cl, cr) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let actual_pan_db = db(rms(&l[sr as usize..]) / rms(&r[sr as usize..]));
        assert!(
            (actual_pan_db - expected_pan_db).abs() < 0.05,
            "stereo pan drifted! expected={expected_pan_db:.3} dB, actual={actual_pan_db:.3} dB"
        );
    }

    #[test]
    fn explosions_and_gunshots_stay_strictly_under_max_level() {
        let sr = 48_000;
        for max_level_db in [-15.0_f32, -20.0] {
            for smooth_loud_peaks in [true, false] {
                let params = GameAudioParams {
                    max_level_db,
                    quiet_boost: 0.8,
                    profile: GameProfile::Footsteps,
                    smooth_loud_peaks,
                };
                let mut proc = GameAudioProcessor::with_params(sr, 2, params);
                let mut l = vec![0.0_f32; 1_200];
                let mut r = vec![0.0_f32; 1_200];
                l.extend(sine_wave(sr, 120.0, 3.0, sr as usize));
                r.extend(sine_wave(sr, 150.0, 3.0, sr as usize));

                for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                    let mut chs: [&mut [f32]; 2] = [cl, cr];
                    let lat = proc.process(sr, &mut chs, params);
                    assert_eq!(lat, 3_000_000);
                }
                let peak = l
                    .iter()
                    .chain(r.iter())
                    .fold(0.0_f32, |m, &x| m.max(x.abs()));
                let allowed = db_to_lin(max_level_db + 0.1);
                assert!(
                    peak <= allowed,
                    "max={max_level_db}, smooth={smooth_loud_peaks}: peak {peak:.5} ({:.2} dBFS) exceeded {allowed:.5}",
                    db(peak)
                );
            }
        }
    }

    #[test]
    fn footsteps_profile_cuts_rumble_and_lifts_presence_while_transparent_is_flat() {
        let sr = 48_000;
        let measure = |profile: GameProfile, freq: f32| -> f32 {
            let params = GameAudioParams {
                max_level_db: -0.5,
                quiet_boost: 0.0,
                profile,
                smooth_loud_peaks: false,
            };
            let mut proc = GameAudioProcessor::with_params(sr, 2, params);
            let mut l = sine_wave(sr, freq, 0.1, sr as usize);
            let mut r = l.clone();
            let in_rms = rms(&l[24_000..]);
            for (cl, cr) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            db(rms(&l[24_000..]) / in_rms)
        };

        for f in [60.0_f32, 180.0, 2_800.0] {
            let g = measure(GameProfile::Transparent, f);
            assert!(
                g.abs() < 0.1,
                "Transparent @ {f} Hz should be flat, got {g:.3} dB"
            );
        }

        let fs_45 = measure(GameProfile::Footsteps, 45.0);
        let fs_180 = measure(GameProfile::Footsteps, 180.0);
        let fs_2800 = measure(GameProfile::Footsteps, 2_800.0);
        assert!(
            fs_45 < -6.0,
            "Footsteps 45 Hz rumble cut should be < -6 dB, got {fs_45:.2} dB"
        );
        assert!(
            fs_2800 - fs_180 > 3.5,
            "Footsteps 2.8 kHz vs 180 Hz lift should be > 3.5 dB, got {:.2} dB",
            fs_2800 - fs_180
        );
    }

    #[test]
    fn steady_game_audio_has_no_pumping_ripple() {
        let sr = 48_000;
        let len = sr as usize * 3;
        let raw: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.15 * (2.0 * PI * 140.0 * t).sin() + 0.08 * (2.0 * PI * 1_400.0 * t).sin()
            })
            .collect();
        let mut l = raw.clone();
        let mut r = raw;
        let mut proc = GameAudioProcessor::new(sr, 2);
        let params = GameAudioParams::default();
        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let win = 2_400;
        let mut min_db = f32::INFINITY;
        let mut max_db = f32::NEG_INFINITY;
        for frame in l[sr as usize * 2..].chunks(win) {
            let fdb = db(rms(frame));
            min_db = min_db.min(fdb);
            max_db = max_db.max(fdb);
        }
        let ripple = max_db - min_db;
        assert!(
            ripple < 0.25,
            "expected steady Game Audio ripple < 0.25 dB, got {ripple:.3} dB"
        );
    }

    #[test]
    fn hostile_inputs_stay_finite_and_bounded() {
        let sr = 48_000;
        let mut proc = GameAudioProcessor::new(sr, 2);
        let profiles = [
            GameProfile::Transparent,
            GameProfile::Footsteps,
            GameProfile::Cinematic,
        ];
        for i in 0..40 {
            let mut l = vec![0.3; 256];
            let mut r = vec![-0.3; 256];
            l[0] = f32::NAN;
            l[1] = f32::INFINITY;
            r[2] = f32::NEG_INFINITY;
            l[3] = 1.0e20;
            r[4] = -1.0e20;
            let params = GameAudioParams {
                max_level_db: if i % 2 == 0 { -15.0 } else { -24.0 },
                quiet_boost: if i % 2 == 0 { 0.0 } else { 1.0 },
                profile: profiles[i % profiles.len()],
                smooth_loud_peaks: i % 3 == 0,
            };
            let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
            proc.process(sr, &mut chs, params);
            for &s in chs[0].iter().chain(chs[1].iter()) {
                assert!(s.is_finite(), "non-finite sample on iter {i}");
                assert!(
                    s.abs() <= db_to_lin(-14.9) + 1.0e-3,
                    "sample escaped ceiling on iter {i}: {s}"
                );
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_realtime_factor() {
        let sr = 48_000;
        let mut proc = GameAudioProcessor::new(sr, 2);
        let params = GameAudioParams::default();
        let mut l = sine_wave(sr, 180.0, 0.25, sr as usize);
        let mut r = sine_wave(sr, 2_200.0, 0.15, sr as usize);

        let start = std::time::Instant::now();
        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let elapsed = start.elapsed();
        println!(
            "Game Audio 1.0s 48 kHz stereo (full DSP): {:.3} ms ({:.3}% of 1 core)",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 100.0
        );
        assert!(
            elapsed.as_millis() < 5,
            "real-time factor too high: {elapsed:?}"
        );
    }
}
