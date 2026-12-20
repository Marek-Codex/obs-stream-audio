//! Dedicated Voice Chat (Discord / Party Chat) DSP pipeline — zero neural denoiser
//! so we never double-process Opus/Krisp/RNNoise:
//! 1. Static Headset Cleanup EQ (gentle mud/harshness control, zero dynamic chatter)
//! 2. Fast-Adapting Multi-Speaker K-Weighted Auto-Leveler + 15 ms RMS Anti-Scream Compressor
//! 3. Shared true 3 ms Lookahead Limiter (default `-10.0 dB`, 5 dB below `-5.0 dB` mic)

use super::biquad::{sanitize, Biquad};
use super::limiter::{
    apply_gain_ramp, db_to_lin, lin_sq_to_db, soft_knee_downward_gr_db, BlockCoeff, KWeightChannel,
    LookaheadLimiter, CONTROL_BLOCK,
};

const DEFAULT_TARGET_LEVEL_DB: f32 = -10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ChatTone {
    /// Clean universal cleanup for mixed Discord/party headsets.
    Balanced = 0,
    /// Softens piercing cheap headsets and sibilance.
    Smooth = 1,
    /// Lifts muffled or distant microphones for better intelligibility.
    Clear = 2,
}

impl ChatTone {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Balanced,
            1 => Self::Smooth,
            2 => Self::Clear,
            _ => Self::Balanced,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VoiceChatParams {
    /// Maximum voice chat ceiling in dBFS (`-30.0..=-1.0`, default `-10.0`, 5 dB below mic).
    pub target_level_db: f32,
    /// `0.0..=1.0` macro scaling the static headset cleanup EQ.
    pub cleanup: f32,
    pub tone: ChatTone,
    pub auto_level: bool,
}

impl Default for VoiceChatParams {
    fn default() -> Self {
        Self {
            target_level_db: DEFAULT_TARGET_LEVEL_DB,
            cleanup: 0.50,
            tone: ChatTone::Balanced,
            auto_level: true,
        }
    }
}

struct ChatEqChannel {
    hpf: Biquad,
    mud: Biquad,
    presence: Biquad,
    deharsh: Biquad,
}

impl ChatEqChannel {
    fn new() -> Self {
        Self {
            hpf: Biquad::identity(),
            mud: Biquad::identity(),
            presence: Biquad::identity(),
            deharsh: Biquad::identity(),
        }
    }

    fn update(&mut self, sample_rate: f32, tone: ChatTone, cleanup: f32) {
        let c = cleanup.clamp(0.0, 1.0);
        let q_bw = std::f32::consts::FRAC_1_SQRT_2;
        match tone {
            ChatTone::Balanced => {
                self.hpf.set_high_pass(sample_rate, 90.0 + 15.0 * c, q_bw);
                self.mud.set_peaking(sample_rate, 340.0, 1.0, -2.5 * c);
                self.presence
                    .set_peaking(sample_rate, 2_200.0, 0.85, 1.5 * c);
                self.deharsh
                    .set_peaking(sample_rate, 5_500.0, 1.0, -2.0 * c);
            }
            ChatTone::Smooth => {
                self.hpf.set_high_pass(sample_rate, 95.0 + 15.0 * c, q_bw);
                self.mud.set_peaking(sample_rate, 360.0, 1.0, -2.5 * c);
                self.presence
                    .set_peaking(sample_rate, 4_800.0, 0.9, -3.5 * c);
                self.deharsh
                    .set_high_shelf(sample_rate, 9_000.0, q_bw, -2.5 * c);
            }
            ChatTone::Clear => {
                self.hpf.set_high_pass(sample_rate, 95.0 + 15.0 * c, q_bw);
                self.mud.set_peaking(sample_rate, 300.0, 1.0, -3.5 * c);
                self.presence
                    .set_peaking(sample_rate, 2_800.0, 0.85, 3.0 * c);
                self.deharsh.set_peaking(sample_rate, 6_500.0, 1.1, -c);
            }
        }
    }

    #[inline]
    fn process_sample(&mut self, dry: f32, mix: f32) -> f32 {
        let x = sanitize(dry);
        let y = self.hpf.process_sample(x);
        let y = self.mud.process_sample(y);
        let y = self.presence.process_sample(y);
        let y = self.deharsh.process_sample(y);
        if mix >= 1.0 {
            sanitize(y)
        } else if mix > 0.0 {
            sanitize(x + (y - x) * mix)
        } else {
            x
        }
    }
}

pub struct VoiceChatProcessor {
    sample_rate: f32,
    eq_channels: Vec<ChatEqChannel>,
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

    smoothed_cleanup: f32,
    last_eq_cleanup: f32,
    last_tone: ChatTone,
}

impl VoiceChatProcessor {
    pub fn with_params(sample_rate: u32, num_channels: usize, initial: VoiceChatParams) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let ch = num_channels.max(1);
        let cleanup = sanitize(initial.cleanup).clamp(0.0, 1.0);
        let tone = initial.tone;
        let target_db = sanitize(initial.target_level_db).clamp(-30.0, -1.0);

        let mut eq_channels: Vec<ChatEqChannel> = (0..ch).map(|_| ChatEqChannel::new()).collect();
        for eq in &mut eq_channels {
            eq.update(sr, tone, cleanup);
        }
        let mut p = Self {
            sample_rate: 48_000.0,
            eq_channels,
            k_filters: (0..ch).map(|_| KWeightChannel::new(sr)).collect(),
            lufs_mean_sq: 0.0,
            activity_mean_sq: 0.0,
            lufs_coeff: BlockCoeff::default(),
            activity_coeff: BlockCoeff::default(),
            level_gain_db: 0.0,
            level_att: BlockCoeff::default(),
            level_rel: BlockCoeff::default(),
            hold_samples_max: 43_200,
            hold_samples_remaining: 0,
            pause_release: BlockCoeff::default(),
            off_smooth: BlockCoeff::default(),
            comp_rms_sq: 0.0,
            comp_rms: BlockCoeff::default(),
            comp_env_db: -60.0,
            comp_att: BlockCoeff::default(),
            comp_rel: BlockCoeff::default(),
            last_dyn_gain: 1.0,
            limiter: LookaheadLimiter::new(sr, ch, target_db, 65.0),
            smoothed_cleanup: cleanup,
            last_eq_cleanup: cleanup,
            last_tone: tone,
        };
        p.set_sample_rate(sr);
        p
    }

    #[cfg(test)]
    pub fn new(sample_rate: u32, num_channels: usize) -> Self {
        Self::with_params(sample_rate, num_channels, VoiceChatParams::default())
    }

    fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0);
        self.sample_rate = sr;
        for eq in &mut self.eq_channels {
            eq.update(sr, self.last_tone, self.smoothed_cleanup);
        }
        for kf in &mut self.k_filters {
            kf.set_sample_rate(sr);
        }

        // Faster multi-speaker adaptation than solo mic while keeping speech natural.
        self.lufs_coeff = BlockCoeff::new(sr, 200.0);
        self.activity_coeff = BlockCoeff::new(sr, 40.0);
        self.level_att = BlockCoeff::new(sr, 120.0);
        self.level_rel = BlockCoeff::new(sr, 450.0);
        self.hold_samples_max = ((sr * 0.9).round() as usize).max(1);
        self.hold_samples_remaining = 0;
        self.pause_release = BlockCoeff::new(sr, 3000.0);
        self.off_smooth = BlockCoeff::new(sr, 80.0);
        self.lufs_mean_sq = 0.0;
        self.activity_mean_sq = 0.0;

        self.comp_rms_sq = 0.0;
        self.comp_rms = BlockCoeff::new(sr, 15.0);
        self.comp_env_db = -60.0;
        self.comp_att = BlockCoeff::new(sr, 10.0);
        self.comp_rel = BlockCoeff::new(sr, 120.0);
        self.last_dyn_gain = 1.0;

        self.limiter.set_sample_rate(sr);
    }

    fn ensure_config(&mut self, sample_rate: u32, num_channels: usize) {
        let sr = sample_rate.max(8_000) as f32;
        if (sr - self.sample_rate).abs() > 0.5 {
            self.set_sample_rate(sr);
        }
        while self.eq_channels.len() < num_channels {
            let mut eq = ChatEqChannel::new();
            eq.update(sr, self.last_tone, self.smoothed_cleanup);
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
        params: VoiceChatParams,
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

        // 1. Static headset cleanup EQ (smoothed block changes, exact bypass at 0%).
        let target_cleanup = sanitize(params.cleanup).clamp(0.0, 1.0);
        self.smoothed_cleanup += (target_cleanup - self.smoothed_cleanup) * 0.35;
        if (target_cleanup - self.smoothed_cleanup).abs() < 0.001 {
            self.smoothed_cleanup = target_cleanup;
        }

        let c = self.smoothed_cleanup;
        let tone = params.tone;
        if (c - self.last_eq_cleanup).abs() > 0.0005 || tone != self.last_tone {
            for eq in &mut self.eq_channels[..num_ch] {
                eq.update(self.sample_rate, tone, c);
            }
            self.last_eq_cleanup = c;
            self.last_tone = tone;
        }

        let eq_mix = if c < 0.05 {
            (c / 0.05).clamp(0.0, 1.0)
        } else {
            1.0
        };
        for (ch_idx, buf) in channels.iter_mut().enumerate() {
            let eq = &mut self.eq_channels[ch_idx];
            for sample in buf.iter_mut() {
                *sample = eq.process_sample(*sample, eq_mix);
            }
        }

        // 2. Stereo-linked multi-speaker K-weighted auto-leveler + 15 ms RMS anti-scream compressor.
        let target_level_db = sanitize(params.target_level_db).clamp(-30.0, -1.0);
        // At default -10.0 dB ceiling, target -21.0 LUFS (-5 dB below -16.0 LUFS mic).
        let target_lufs = target_level_db - 11.0;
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
                    let slice = &channels[ch_idx][offset..offset + n];
                    for &sample in slice {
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

                if activity_lufs > -46.0 && lufs > -46.0 {
                    self.hold_samples_remaining = self.hold_samples_max;
                    let desired_gain_db = (target_lufs - lufs).clamp(-12.0, 12.0);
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
                    soft_knee_downward_gr_db(self.comp_env_db, comp_thresh_db, 3.5, 6.0);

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

        // 3. True 3 ms lookahead limiter enforcing Target Level strictly.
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
    fn multi_speaker_leveler_evens_out_quiet_and_loud_friends_not_silence() {
        let sr = 48_000;
        let params = VoiceChatParams {
            target_level_db: DEFAULT_TARGET_LEVEL_DB,
            cleanup: 0.0,
            tone: ChatTone::Balanced,
            auto_level: true,
        };

        let mut proc_quiet = VoiceChatProcessor::with_params(sr, 2, params);
        let q_amp = db_to_lin(-32.0) * std::f32::consts::SQRT_2;
        let mut ql = sine_wave(sr, 350.0, q_amp, sr as usize * 4);
        let mut qr = ql.clone();
        for (cl, cr) in ql.chunks_mut(512).zip(qr.chunks_mut(512)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_quiet.process(sr, &mut chs, params);
        }
        let quiet_out_db = db(rms(&ql[sr as usize * 3..]));

        let mut proc_loud = VoiceChatProcessor::with_params(sr, 2, params);
        let l_amp = db_to_lin(-6.0) * std::f32::consts::SQRT_2;
        let mut ll = sine_wave(sr, 350.0, l_amp, sr as usize * 4);
        let mut lr = ll.clone();
        for (cl, cr) in ll.chunks_mut(512).zip(lr.chunks_mut(512)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc_loud.process(sr, &mut chs, params);
        }
        let loud_out_db = db(rms(&ll[sr as usize * 3..]));

        let diff = (loud_out_db - quiet_out_db).abs();
        assert!(
            diff < 3.5,
            "expected quiet ({quiet_out_db:.2} dBFS) and loud ({loud_out_db:.2} dBFS) speakers within 3.5 dB, got {diff:.2} dB"
        );
        assert!(
            loud_out_db < -10.0,
            "expected leveled chat RMS cleanly below -10.0 dBFS ceiling, got {loud_out_db:.2} dBFS"
        );

        let mut proc_sil = VoiceChatProcessor::with_params(sr, 2, params);
        let s_amp = db_to_lin(-65.0) * std::f32::consts::SQRT_2;
        let mut sl = sine_wave(sr, 350.0, s_amp, sr as usize * 3);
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
    fn ceiling_strictly_enforced_under_scream_transient() {
        let sr = 48_000;
        let params = VoiceChatParams::default(); // -10.0 dB
        let mut proc = VoiceChatProcessor::new(sr, 2);

        let mut l = vec![0.0_f32; 1_200];
        let mut r = vec![0.0_f32; 1_200];
        l.extend(sine_wave(sr, 900.0, 3.0, sr as usize));
        r.extend(sine_wave(sr, 950.0, 3.0, sr as usize));

        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            let lat = proc.process(sr, &mut chs, params);
            assert_eq!(lat, 3_000_000);
        }
        let peak = l
            .iter()
            .chain(r.iter())
            .fold(0.0_f32, |m, &x| m.max(x.abs()));
        let allowed = db_to_lin(params.target_level_db + 0.1);
        assert!(
            peak <= allowed,
            "expected scream transient <= {allowed:.5} (-9.9 dBFS), got {peak:.5} ({:.2} dBFS)",
            db(peak)
        );
    }

    #[test]
    fn chat_tone_profiles_shape_headset_spectrum_cleanly() {
        let sr = 48_000;
        let measure = |tone: ChatTone, cleanup: f32, freq: f32| -> f32 {
            let params = VoiceChatParams {
                target_level_db: -1.0,
                cleanup,
                tone,
                auto_level: false,
            };
            let mut proc = VoiceChatProcessor::with_params(sr, 2, params);
            let mut l = sine_wave(sr, freq, 0.08, sr as usize);
            let mut r = l.clone();
            let in_rms = rms(&l[24_000..]);
            for (cl, cr) in l.chunks_mut(1024).zip(r.chunks_mut(1024)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            db(rms(&l[24_000..]) / in_rms)
        };

        let smooth_4800 = measure(ChatTone::Smooth, 1.0, 4_800.0);
        let clear_4800 = measure(ChatTone::Clear, 1.0, 4_800.0);
        assert!(
            smooth_4800 < clear_4800 - 3.0,
            "expected Smooth 4.8 kHz ({smooth_4800:.2}) < Clear ({clear_4800:.2}) by > 3 dB"
        );

        let clear_2800 = measure(ChatTone::Clear, 1.0, 2_800.0);
        let smooth_2800 = measure(ChatTone::Smooth, 1.0, 2_800.0);
        assert!(
            clear_2800 > smooth_2800 + 3.0,
            "expected Clear 2.8 kHz ({clear_2800:.2}) > Smooth ({smooth_2800:.2}) by > 3 dB"
        );

        let bypass = measure(ChatTone::Balanced, 0.0, 2_200.0);
        assert!(
            bypass.abs() < 0.1,
            "expected cleanup 0% transparent (< 0.1 dB), got {bypass:.3} dB"
        );
    }

    #[test]
    fn excited_speaker_has_no_chatter_ripple() {
        let sr = 48_000;
        let len = sr as usize * 3;
        let raw: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.28 * (2.0 * PI * 140.0 * t).sin()
                    + 0.16 * (2.0 * PI * 280.0 * t).sin()
                    + 0.10 * (2.0 * PI * 700.0 * t).sin()
                    + 0.06 * (2.0 * PI * 3_200.0 * t).sin()
            })
            .collect();
        let mut l = raw.clone();
        let mut r = raw;
        let mut proc = VoiceChatProcessor::new(sr, 2);
        let params = VoiceChatParams::default();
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
            "expected excited Voice Chat ripple < 0.25 dB, got {ripple:.3} dB"
        );
    }

    #[test]
    fn hostile_inputs_stay_finite_and_bounded() {
        let sr = 48_000;
        let mut proc = VoiceChatProcessor::new(sr, 2);
        let tones = [ChatTone::Balanced, ChatTone::Smooth, ChatTone::Clear];
        for i in 0..40 {
            let mut l = vec![0.4; 256];
            let mut r = vec![-0.4; 256];
            l[0] = f32::NAN;
            l[1] = f32::INFINITY;
            r[2] = f32::NEG_INFINITY;
            l[3] = 1.0e20;
            r[4] = -1.0e20;
            let params = VoiceChatParams {
                target_level_db: if i % 2 == 0 { -10.0 } else { -18.0 },
                cleanup: if i % 2 == 0 { 0.0 } else { 1.0 },
                tone: tones[i % tones.len()],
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
        let mut proc = VoiceChatProcessor::new(sr, 2);
        let params = VoiceChatParams::default();
        let mut l = sine_wave(sr, 300.0, 0.25, sr as usize);
        let mut r = sine_wave(sr, 320.0, 0.25, sr as usize);

        let start = std::time::Instant::now();
        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let elapsed = start.elapsed();
        println!(
            "Voice Chat 1.0s 48 kHz stereo (full DSP): {:.3} ms ({:.3}% of 1 core)",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 100.0
        );
        assert!(
            elapsed.as_millis() < 5,
            "real-time factor too high: {elapsed:?}"
        );
    }
}
