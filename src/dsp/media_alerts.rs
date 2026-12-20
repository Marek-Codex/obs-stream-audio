//! Dedicated Media & Alerts DSP pipeline for OBS Browser Sources, Alerts, TTS,
//! soundboards, and reaction/video clips:
//! 1. Static Sound Polish EQ (subsonic 30 Hz HPF by default to kill DC/meme rumble)
//! 2. 100% Stereo-Linked Short-Burst K-Weighted Auto-Leveler (`[-18, +10] dB`) +
//!    Fast Anti-Blast 12 ms RMS Soft-Knee Compressor (4.0:1, 6 dB knee)
//! 3. Fast-Recovery (`50 ms`) Shared true 3 ms Lookahead Limiter (default `-10.0 dB`)

use super::biquad::{sanitize, Biquad};
use super::limiter::{
    apply_gain_ramp, db_to_lin, lin_sq_to_db, soft_knee_downward_gr_db, BlockCoeff, KWeightChannel,
    LookaheadLimiter, CONTROL_BLOCK,
};

const DEFAULT_TARGET_LEVEL_DB: f32 = -10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum MediaPolish {
    /// Subsonic 30 Hz HPF only — transparent across the audible range.
    Transparent = 0,
    /// Softens screechy/harsh alerts and distorted meme clips.
    Smooth = 1,
    /// Clears low mud and boosts vocal intelligibility for TTS and videos.
    VoiceFocus = 2,
}

impl MediaPolish {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Transparent,
            1 => Self::Smooth,
            2 => Self::VoiceFocus,
            _ => Self::Transparent,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MediaAlertsParams {
    /// Maximum ceiling in dBFS (`-30.0..=-1.0`, default `-10.0` matching Voice Chat tier).
    pub target_level_db: f32,
    pub polish: MediaPolish,
    pub auto_level: bool,
}

impl Default for MediaAlertsParams {
    fn default() -> Self {
        Self {
            target_level_db: DEFAULT_TARGET_LEVEL_DB,
            polish: MediaPolish::Transparent,
            auto_level: true,
        }
    }
}

struct MediaEqChannel {
    hpf: Biquad,
    band1: Biquad,
    band2: Biquad,
}

impl MediaEqChannel {
    fn new() -> Self {
        Self {
            hpf: Biquad::identity(),
            band1: Biquad::identity(),
            band2: Biquad::identity(),
        }
    }

    fn update(&mut self, sample_rate: f32, polish: MediaPolish) {
        let q_bw = std::f32::consts::FRAC_1_SQRT_2;
        match polish {
            MediaPolish::Transparent => {
                // Remove DC offset and blown-out sub-20 Hz thumps while staying flat above 80 Hz.
                self.hpf.set_high_pass(sample_rate, 30.0, q_bw);
                self.band1 = Biquad::identity();
                self.band2 = Biquad::identity();
            }
            MediaPolish::Smooth => {
                self.hpf.set_high_pass(sample_rate, 45.0, q_bw);
                self.band1.set_peaking(sample_rate, 4_500.0, 0.9, -2.5);
                self.band2.set_high_shelf(sample_rate, 10_000.0, q_bw, -2.0);
            }
            MediaPolish::VoiceFocus => {
                self.hpf.set_high_pass(sample_rate, 75.0, q_bw);
                self.band1.set_peaking(sample_rate, 300.0, 1.0, -2.0);
                self.band2.set_peaking(sample_rate, 2_800.0, 0.85, 2.0);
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

pub struct MediaAlertsProcessor {
    sample_rate: f32,
    eq_channels: Vec<MediaEqChannel>,
    last_polish: MediaPolish,

    k_filters: Vec<KWeightChannel>,
    lufs_mean_sq: f32,
    activity_mean_sq: f32,
    lufs_coeff: BlockCoeff,
    activity_coeff: BlockCoeff,

    level_gain_db: f32,
    level_att: BlockCoeff,
    level_rel: BlockCoeff,
    hold_samples_max: usize,
    hold_samples_remaining: usize,
    pause_release: BlockCoeff,
    off_smooth: BlockCoeff,

    comp_rms_sq: f32,
    comp_rms: BlockCoeff,
    comp_env_db: f32,
    comp_att: BlockCoeff,
    comp_rel: BlockCoeff,
    last_dyn_gain: f32,

    limiter: LookaheadLimiter,
}

impl MediaAlertsProcessor {
    pub fn with_params(sample_rate: u32, num_channels: usize, initial: MediaAlertsParams) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let ch = num_channels.max(1);
        let polish = initial.polish;
        let target_db = sanitize(initial.target_level_db).clamp(-30.0, -1.0);

        let mut eq_channels: Vec<MediaEqChannel> = (0..ch).map(|_| MediaEqChannel::new()).collect();
        for eq in &mut eq_channels {
            eq.update(sr, polish);
        }
        let mut p = Self {
            sample_rate: 48_000.0,
            eq_channels,
            last_polish: polish,
            k_filters: (0..ch).map(|_| KWeightChannel::new(sr)).collect(),
            lufs_mean_sq: 0.0,
            activity_mean_sq: 0.0,
            lufs_coeff: BlockCoeff::default(),
            activity_coeff: BlockCoeff::default(),
            level_gain_db: 0.0,
            level_att: BlockCoeff::default(),
            level_rel: BlockCoeff::default(),
            hold_samples_max: 57_600,
            hold_samples_remaining: 0,
            pause_release: BlockCoeff::default(),
            off_smooth: BlockCoeff::default(),
            comp_rms_sq: 0.0,
            comp_rms: BlockCoeff::default(),
            comp_env_db: -60.0,
            comp_att: BlockCoeff::default(),
            comp_rel: BlockCoeff::default(),
            last_dyn_gain: 1.0,
            // Snappy 50 ms limiter recovery keeps alert tails & video audio clean.
            limiter: LookaheadLimiter::new(sr, ch, target_db, 50.0),
        };
        p.set_sample_rate(sr);
        p
    }

    #[cfg(test)]
    pub fn new(sample_rate: u32, num_channels: usize) -> Self {
        Self::with_params(sample_rate, num_channels, MediaAlertsParams::default())
    }

    fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0);
        self.sample_rate = sr;
        for eq in &mut self.eq_channels {
            eq.update(sr, self.last_polish);
        }
        for kf in &mut self.k_filters {
            kf.set_sample_rate(sr);
        }

        // Fast short-burst tracking for wildly varying alerts, TTS, and video clips.
        self.lufs_coeff = BlockCoeff::new(sr, 150.0);
        self.activity_coeff = BlockCoeff::new(sr, 35.0);
        self.level_att = BlockCoeff::new(sr, 80.0);
        self.level_rel = BlockCoeff::new(sr, 500.0);
        self.hold_samples_max = ((sr * 1.2).round() as usize).max(1);
        self.hold_samples_remaining = 0;
        self.pause_release = BlockCoeff::new(sr, 4000.0);
        self.off_smooth = BlockCoeff::new(sr, 80.0);
        self.lufs_mean_sq = 0.0;
        self.activity_mean_sq = 0.0;

        self.comp_rms_sq = 0.0;
        self.comp_rms = BlockCoeff::new(sr, 12.0);
        self.comp_env_db = -60.0;
        self.comp_att = BlockCoeff::new(sr, 8.0);
        self.comp_rel = BlockCoeff::new(sr, 110.0);
        self.last_dyn_gain = 1.0;

        self.limiter.set_sample_rate(sr);
    }

    fn ensure_config(&mut self, sample_rate: u32, num_channels: usize) {
        let sr = sample_rate.max(8_000) as f32;
        if (sr - self.sample_rate).abs() > 0.5 {
            self.set_sample_rate(sr);
        }
        while self.eq_channels.len() < num_channels {
            let mut eq = MediaEqChannel::new();
            eq.update(sr, self.last_polish);
            self.eq_channels.push(eq);
        }
        while self.k_filters.len() < num_channels {
            self.k_filters.push(KWeightChannel::new(sr));
        }
        self.limiter.ensure_channels(num_channels);
    }

    /// Processes audio buffers in-place. Returns the 3 ms lookahead limiter latency in nanoseconds.
    pub fn process(
        &mut self,
        sample_rate: u32,
        channels: &mut [&mut [f32]],
        params: MediaAlertsParams,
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

        // 1. Static Sound Polish EQ (always cleans sub-30 Hz DC/rumble in Transparent mode).
        if params.polish != self.last_polish {
            for eq in &mut self.eq_channels[..num_ch] {
                eq.update(self.sample_rate, params.polish);
            }
            self.last_polish = params.polish;
        }
        for (ch_idx, buf) in channels.iter_mut().enumerate() {
            let eq = &mut self.eq_channels[ch_idx];
            for sample in buf.iter_mut() {
                *sample = eq.process_sample(*sample);
            }
        }

        // 2. Stereo-linked short-burst K-weighted leveler + fast anti-blast RMS compressor.
        let target_level_db = sanitize(params.target_level_db).clamp(-30.0, -1.0);
        let target_lufs = target_level_db - 10.0;
        let comp_thresh_db = target_level_db - 6.0;
        let inv_ch = 1.0 / num_ch as f32;

        let mut offset = 0usize;
        while offset < frames {
            let n = (frames - offset).min(CONTROL_BLOCK);
            let inv_n = 1.0 / n as f32;

            let target_dyn_gain = if params.auto_level {
                let mut k_sum_sq = 0.0_f32;
                let mut raw_sum_sq = 0.0_f32;
                for ch_idx in 0..num_ch {
                    let kf = &mut self.k_filters[ch_idx];
                    for &sample in &channels[ch_idx][offset..offset + n] {
                        let s = sanitize(sample);
                        let ks = kf.process_sample(s);
                        k_sum_sq += ks * ks;
                        raw_sum_sq += s * s;
                    }
                }
                let k_mean_sq = k_sum_sq * inv_ch * inv_n;
                let raw_mean_sq = raw_sum_sq * inv_ch * inv_n;

                self.activity_mean_sq =
                    self.activity_coeff
                        .integrate(self.activity_mean_sq, k_mean_sq, n);
                self.lufs_mean_sq = self.lufs_coeff.integrate(self.lufs_mean_sq, k_mean_sq, n);

                let lufs = -0.691 + lin_sq_to_db(self.lufs_mean_sq);
                let activity_lufs = -0.691 + lin_sq_to_db(self.activity_mean_sq);

                if activity_lufs > -48.0 && lufs > -48.0 {
                    self.hold_samples_remaining = self.hold_samples_max;
                    let desired_gain_db = (target_lufs - lufs).clamp(-18.0, 10.0);
                    let coeff = if desired_gain_db < self.level_gain_db {
                        self.level_att
                    } else {
                        self.level_rel
                    };
                    self.level_gain_db = coeff.smooth(self.level_gain_db, desired_gain_db, n);
                } else if self.hold_samples_remaining > 0 {
                    self.hold_samples_remaining = self.hold_samples_remaining.saturating_sub(n);
                } else {
                    self.level_gain_db *= self.pause_release.for_len(n);
                }

                self.comp_rms_sq = self.comp_rms.integrate(self.comp_rms_sq, raw_mean_sq, n);
                let leveled_rms_db = lin_sq_to_db(self.comp_rms_sq) + self.level_gain_db;
                let comp_target_db = leveled_rms_db.max(-60.0);
                let comp_coeff = if comp_target_db > self.comp_env_db {
                    self.comp_att
                } else {
                    self.comp_rel
                };
                self.comp_env_db = comp_coeff.smooth(self.comp_env_db, comp_target_db, n);
                let comp_gr_db =
                    soft_knee_downward_gr_db(self.comp_env_db, comp_thresh_db, 4.0, 6.0);

                db_to_lin(self.level_gain_db + comp_gr_db)
            } else {
                self.level_gain_db *= self.off_smooth.for_len(n);
                self.hold_samples_remaining = 0;
                self.comp_rms_sq = 0.0;
                self.comp_env_db = -60.0;
                db_to_lin(self.level_gain_db)
            };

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

        // 3. Fast-recovery shared 3 ms lookahead limiter enforcing Target Level strictly.
        self.limiter.process_block(channels, target_level_db)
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
    fn levels_loud_meme_alert_and_quiet_clip_without_boosting_silence() {
        let sr = 48_000;
        let params = MediaAlertsParams::default();

        let mut proc_loud = MediaAlertsProcessor::new(sr, 2);
        let mut ll = sine_wave(
            sr,
            440.0,
            db_to_lin(-4.0) * std::f32::consts::SQRT_2,
            sr as usize * 3,
        );
        let mut lr = ll.clone();
        for (cl, cr) in ll.chunks_mut(512).zip(lr.chunks_mut(512)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_loud.process(sr, &mut chs, params);
        }
        let loud_out_db = db(rms(&ll[sr as usize * 2..]));

        let mut proc_quiet = MediaAlertsProcessor::new(sr, 2);
        let mut ql = sine_wave(
            sr,
            440.0,
            db_to_lin(-32.0) * std::f32::consts::SQRT_2,
            sr as usize * 5,
        );
        let mut qr = ql.clone();
        for (cl, cr) in ql.chunks_mut(512).zip(qr.chunks_mut(512)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_quiet.process(sr, &mut chs, params);
        }
        let quiet_out_db = db(rms(&ql[sr as usize * 4..]));

        let diff = (loud_out_db - quiet_out_db).abs();
        assert!(
            diff < 3.5,
            "expected loud ({loud_out_db:.2} dBFS) and quiet ({quiet_out_db:.2} dBFS) clips within 3.5 dB, got {diff:.2} dB"
        );
        assert!(
            loud_out_db < -10.0,
            "expected leveled clip RMS cleanly below -10.0 dBFS ceiling, got {loud_out_db:.2} dBFS"
        );

        let mut proc_sil = MediaAlertsProcessor::new(sr, 2);
        let mut sl = sine_wave(
            sr,
            440.0,
            db_to_lin(-65.0) * std::f32::consts::SQRT_2,
            sr as usize * 3,
        );
        let mut sr_ch = sl.clone();
        let in_sil_db = db(rms(&sl[sr as usize * 2..]));
        for (cl, cr) in sl.chunks_mut(512).zip(sr_ch.chunks_mut(512)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_sil.process(sr, &mut chs, params);
        }
        let out_sil_db = db(rms(&sl[sr as usize * 2..]));
        assert!(
            (out_sil_db - in_sil_db).abs() < 1.0,
            "expected -65 dBFS silence unboosted: in={in_sil_db:.2}, out={out_sil_db:.2}"
        );
    }

    #[test]
    fn catches_sudden_ear_rape_alert_transient_under_target_level() {
        let sr = 48_000;
        let params = MediaAlertsParams::default(); // -10.0 dB
        let mut proc = MediaAlertsProcessor::new(sr, 2);

        let mut l = vec![0.0_f32; 1_200];
        let mut r = vec![0.0_f32; 1_200];
        l.extend(sine_wave(sr, 1_200.0, 4.0, sr as usize));
        r.extend(sine_wave(sr, 1_300.0, 4.0, sr as usize));

        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            let lat = proc.process(sr, &mut chs, params);
            assert_eq!(lat, 3_000_000);
        }
        let peak = l
            .iter()
            .chain(r.iter())
            .fold(0.0_f32, |m, &x| m.max(x.abs()));
        let allowed = db_to_lin(-9.9);
        assert!(
            peak <= allowed,
            "expected ear-rape transient <= {allowed:.5} (-9.9 dBFS), got {peak:.5} ({:.2} dBFS)",
            db(peak)
        );
    }

    #[test]
    fn media_polish_profiles_behave_as_designed() {
        let sr = 48_000;
        let measure = |polish: MediaPolish, freq: f32| -> f32 {
            let params = MediaAlertsParams {
                target_level_db: -1.0,
                polish,
                auto_level: false,
            };
            let mut proc = MediaAlertsProcessor::with_params(sr, 2, params);
            let mut l = sine_wave(sr, freq, 0.08, sr as usize * 2);
            let mut r = l.clone();
            let in_rms = rms(&l[sr as usize..]);
            for (cl, cr) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            db(rms(&l[sr as usize..]) / in_rms)
        };

        for f in [200.0_f32, 2_800.0, 4_500.0] {
            let g = measure(MediaPolish::Transparent, f);
            assert!(
                g.abs() < 0.15,
                "Transparent @ {f} Hz should be flat (< 0.15 dB), got {g:.3} dB"
            );
        }
        let sub_15 = measure(MediaPolish::Transparent, 15.0);
        assert!(
            sub_15 < -10.0,
            "Transparent 15 Hz DC/subsonic cut should be < -10 dB, got {sub_15:.2} dB"
        );

        let smooth_4500 = measure(MediaPolish::Smooth, 4_500.0);
        let trans_4500 = measure(MediaPolish::Transparent, 4_500.0);
        assert!(
            smooth_4500 < trans_4500 - 2.0,
            "Smooth 4.5 kHz ({smooth_4500:.2}) should be > 2 dB below Transparent ({trans_4500:.2})"
        );

        let vf_300 = measure(MediaPolish::VoiceFocus, 300.0);
        let vf_2800 = measure(MediaPolish::VoiceFocus, 2_800.0);
        assert!(
            vf_2800 - vf_300 > 3.0,
            "VoiceFocus 2.8 kHz vs 300 Hz lift should be > 3 dB, got {:.2} dB",
            vf_2800 - vf_300
        );
    }

    #[test]
    fn preserves_stereo_pan_and_has_no_ripple() {
        let sr = 48_000;
        let mut proc = MediaAlertsProcessor::new(sr, 2);
        let params = MediaAlertsParams::default();
        let mut l = sine_wave(
            sr,
            1_400.0,
            db_to_lin(-22.0) * std::f32::consts::SQRT_2,
            sr as usize * 3,
        );
        let mut r = sine_wave(
            sr,
            1_400.0,
            db_to_lin(-30.0) * std::f32::consts::SQRT_2,
            sr as usize * 3,
        );
        let expected_pan_db = db(rms(&l[sr as usize * 2..]) / rms(&r[sr as usize * 2..]));

        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let actual_pan_db = db(rms(&l[sr as usize * 2..]) / rms(&r[sr as usize * 2..]));
        assert!(
            (actual_pan_db - expected_pan_db).abs() < 0.05,
            "stereo pan drifted! expected={expected_pan_db:.3}, actual={actual_pan_db:.3}"
        );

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
            "expected steady Media & Alerts ripple < 0.25 dB, got {ripple:.3} dB"
        );
    }

    #[test]
    fn hostile_inputs_stay_finite_and_bounded() {
        let sr = 48_000;
        let mut proc = MediaAlertsProcessor::new(sr, 2);
        let polishes = [
            MediaPolish::Transparent,
            MediaPolish::Smooth,
            MediaPolish::VoiceFocus,
        ];
        for i in 0..40 {
            let mut l = vec![0.4; 256];
            let mut r = vec![-0.4; 256];
            l[0] = f32::NAN;
            l[1] = f32::INFINITY;
            r[2] = f32::NEG_INFINITY;
            l[3] = 1.0e20;
            r[4] = -1.0e20;
            let params = MediaAlertsParams {
                target_level_db: if i % 2 == 0 { -10.0 } else { -18.0 },
                polish: polishes[i % polishes.len()],
                auto_level: i % 3 == 0,
            };
            let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
            proc.process(sr, &mut chs, params);
            for &s in chs[0].iter().chain(chs[1].iter()) {
                assert!(s.is_finite(), "non-finite sample on iter {i}");
                assert!(
                    s.abs() <= db_to_lin(-9.9) + 1.0e-3,
                    "sample escaped ceiling on iter {i}: {s}"
                );
            }
        }
    }

    #[test]
    #[ignore]
    fn bench_realtime_factor() {
        let sr = 48_000;
        let mut proc = MediaAlertsProcessor::new(sr, 2);
        let params = MediaAlertsParams::default();
        let mut l = sine_wave(sr, 350.0, 0.25, sr as usize);
        let mut r = sine_wave(sr, 440.0, 0.20, sr as usize);

        let start = std::time::Instant::now();
        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let elapsed = start.elapsed();
        println!(
            "Media & Alerts 1.0s 48 kHz stereo (full DSP): {:.3} ms ({:.3}% of 1 core)",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 100.0
        );
        assert!(
            elapsed.as_millis() < 2,
            "real-time factor too high: {elapsed:?}"
        );
    }
}
