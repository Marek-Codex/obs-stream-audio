//! Vocal Clarity broadcast DSP pipeline:
//! High-Pass Filter (first!) -> Smooth Continuous DeepFilterNet3 ->
//! Static Studio Voice Tone EQ -> K-Weighted (LUFS) Auto-Leveler +
//! Smooth 15 ms RMS Soft-Knee Compressor -> Configurable 3 ms Lookahead Limiter.

use super::biquad::{sanitize, Biquad};
use super::denoiser::{DenoiserBank, NoiseSuppressionMode};
use super::limiter::{
    apply_gain_ramp, db_to_lin, lin_sq_to_db, soft_knee_downward_gr_db, BlockCoeff, KWeightChannel,
    LookaheadLimiter, CONTROL_BLOCK,
};

const DEFAULT_MAX_LEVEL_DB: f32 = -5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum VoiceTone {
    /// Balanced universal curve for any voice and microphone.
    Natural = 0,
    /// Warm radio/podcast curve with gentle low-end body.
    Broadcast = 1,
    /// Forward clarity curve for dark dynamic mics (e.g., SM7B).
    Crisp = 2,
    /// Gentle de-harsher curve for bright or sibilant mics.
    Smooth = 3,
}

impl VoiceTone {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Natural,
            1 => Self::Broadcast,
            2 => Self::Crisp,
            3 => Self::Smooth,
            _ => Self::Natural,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VocalClarityParams {
    /// `0.0..=1.0` macro scaling the High-Pass Filter and selected Voice Tone EQ.
    pub clarity: f32,
    pub voice_tone: VoiceTone,
    pub noise_mode: NoiseSuppressionMode,
    pub auto_level: bool,
    /// `-12.0..=12.0` dB trim before the safety limiter.
    pub output_gain_db: f32,
    /// `-24.0..=-0.5` dB configurable safety limiter ceiling (default `-5.0`).
    pub max_level_db: f32,
}

impl Default for VocalClarityParams {
    fn default() -> Self {
        Self {
            clarity: 0.55,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Balanced,
            auto_level: true,
            output_gain_db: 0.0,
            max_level_db: DEFAULT_MAX_LEVEL_DB,
        }
    }
}

struct ToneEqChannel {
    aux: Biquad,
    mud: Biquad,
    presence: Biquad,
    air: Biquad,
}

impl ToneEqChannel {
    fn new() -> Self {
        Self {
            aux: Biquad::identity(),
            mud: Biquad::identity(),
            presence: Biquad::identity(),
            air: Biquad::identity(),
        }
    }

    fn update(&mut self, sample_rate: f32, tone: VoiceTone, clarity: f32) {
        let c = clarity.clamp(0.0, 1.0);
        match tone {
            VoiceTone::Natural => {
                self.aux = Biquad::identity();
                self.mud.set_peaking(sample_rate, 280.0, 1.0, -2.5 * c);
                self.presence
                    .set_peaking(sample_rate, 3_000.0, 0.85, 2.5 * c);
                self.air.set_high_shelf(
                    sample_rate,
                    10_500.0,
                    std::f32::consts::FRAC_1_SQRT_2,
                    1.0 * c,
                );
            }
            VoiceTone::Broadcast => {
                self.aux.set_peaking(sample_rate, 130.0, 0.9, 2.0 * c);
                self.mud.set_peaking(sample_rate, 300.0, 1.1, -3.0 * c);
                self.presence
                    .set_peaking(sample_rate, 2_800.0, 0.85, 2.5 * c);
                self.air.set_high_shelf(
                    sample_rate,
                    11_000.0,
                    std::f32::consts::FRAC_1_SQRT_2,
                    0.8 * c,
                );
            }
            VoiceTone::Crisp => {
                self.aux = Biquad::identity();
                self.mud.set_peaking(sample_rate, 260.0, 1.0, -4.0 * c);
                self.presence
                    .set_peaking(sample_rate, 3_400.0, 0.85, 4.0 * c);
                self.air.set_high_shelf(
                    sample_rate,
                    10_000.0,
                    std::f32::consts::FRAC_1_SQRT_2,
                    2.0 * c,
                );
            }
            VoiceTone::Smooth => {
                self.aux.set_peaking(sample_rate, 6_500.0, 1.1, -2.5 * c);
                self.mud.set_peaking(sample_rate, 270.0, 1.0, -2.5 * c);
                self.presence
                    .set_peaking(sample_rate, 2_200.0, 0.8, 1.5 * c);
                self.air = Biquad::identity();
            }
        }
    }

    #[inline]
    fn process_sample(&mut self, dry: f32, clarity: f32) -> f32 {
        let x = sanitize(dry);
        let y = self.aux.process_sample(x);
        let y = self.mud.process_sample(y);
        let y = self.presence.process_sample(y);
        let y = self.air.process_sample(y);
        if clarity < 0.05 {
            let mix = (clarity / 0.05).clamp(0.0, 1.0);
            sanitize(x + (y - x) * mix)
        } else {
            sanitize(y)
        }
    }
}

fn hpf_cutoff_hz(tone: VoiceTone, clarity: f32) -> f32 {
    let c = clarity.clamp(0.0, 1.0);
    match tone {
        VoiceTone::Natural => 75.0 + 10.0 * c,
        VoiceTone::Broadcast => 70.0 + 10.0 * c,
        VoiceTone::Crisp => 85.0 + 15.0 * c,
        VoiceTone::Smooth => 80.0 + 15.0 * c,
    }
}

/// Stereo-linked K-weighted activity-gated loudness auto-leveler,
/// smooth 15 ms RMS soft-knee compressor, and shared 3 ms lookahead limiter.
pub struct VocalDynamics {
    sample_rate: f32,
    k_filters: Vec<KWeightChannel>,
    lufs_mean_sq: f32,
    activity_mean_sq: f32,
    lufs_coeff: BlockCoeff,
    activity_coeff: BlockCoeff,
    hold_samples_remaining: usize,
    hold_samples_max: usize,
    pause_release: BlockCoeff,
    off_smooth: BlockCoeff,
    level_gain_db: f32,
    level_att: BlockCoeff,
    level_rel: BlockCoeff,

    comp_rms_sq: f32,
    comp_rms: BlockCoeff,
    comp_env_db: f32,
    comp_att: BlockCoeff,
    comp_rel: BlockCoeff,
    gain_smooth: BlockCoeff,
    last_dyn_gain: f32,

    limiter: LookaheadLimiter,
}

impl VocalDynamics {
    pub fn new(sample_rate: f32, num_channels: usize, initial_ceiling_db: f32) -> Self {
        let n = num_channels.max(1);
        let mut d = Self {
            sample_rate: 48_000.0,
            k_filters: (0..n).map(|_| KWeightChannel::new(sample_rate)).collect(),
            lufs_mean_sq: 0.0,
            activity_mean_sq: 0.0,
            lufs_coeff: BlockCoeff::default(),
            activity_coeff: BlockCoeff::default(),
            hold_samples_remaining: 0,
            hold_samples_max: 86_400,
            pause_release: BlockCoeff::default(),
            off_smooth: BlockCoeff::default(),
            level_gain_db: 0.0,
            level_att: BlockCoeff::default(),
            level_rel: BlockCoeff::default(),
            comp_rms_sq: 0.0,
            comp_rms: BlockCoeff::default(),
            comp_env_db: -60.0,
            comp_att: BlockCoeff::default(),
            comp_rel: BlockCoeff::default(),
            gain_smooth: BlockCoeff::default(),
            last_dyn_gain: 1.0,
            limiter: LookaheadLimiter::new(sample_rate, n, initial_ceiling_db, 65.0),
        };
        d.set_sample_rate(sample_rate);
        d
    }

    pub fn ensure_channels(&mut self, num_channels: usize) {
        let sr = self.sample_rate;
        while self.k_filters.len() < num_channels {
            self.k_filters.push(KWeightChannel::new(sr));
        }
        self.limiter.ensure_channels(num_channels);
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0);
        self.sample_rate = sr;
        for kf in &mut self.k_filters {
            kf.set_sample_rate(sr);
        }

        self.lufs_coeff = BlockCoeff::new(sr, 300.0);
        self.activity_coeff = BlockCoeff::new(sr, 50.0);
        self.hold_samples_max = ((sr * 1.8).round() as usize).max(1);
        self.hold_samples_remaining = 0;
        self.pause_release = BlockCoeff::new(sr, 6000.0);
        self.off_smooth = BlockCoeff::new(sr, 80.0);
        self.lufs_mean_sq = 0.0;
        self.activity_mean_sq = 0.0;
        self.level_att = BlockCoeff::new(sr, 250.0);
        self.level_rel = BlockCoeff::new(sr, 850.0);

        self.comp_rms_sq = 0.0;
        self.comp_rms = BlockCoeff::new(sr, 15.0);
        self.comp_env_db = -60.0;
        self.comp_att = BlockCoeff::new(sr, 15.0);
        self.comp_rel = BlockCoeff::new(sr, 150.0);
        self.gain_smooth = BlockCoeff::new(sr, 10.0);
        self.last_dyn_gain = 1.0;

        self.limiter.set_sample_rate(sr);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn process(
        &mut self,
        channels: &mut [&mut [f32]],
        auto_level: bool,
        denoiser_active: bool,
        snr_db: f32,
        target_out_gain_lin: f32,
        current_out_gain_lin: &mut f32,
        max_level_db: f32,
    ) -> u64 {
        let num_ch = channels.len();
        if num_ch == 0 {
            return self.limiter.lookahead_latency_ns();
        }
        self.ensure_channels(num_ch);
        let frames = channels[0].len();
        if frames == 0 {
            return self.limiter.lookahead_latency_ns();
        }

        let inv_ch = 1.0 / num_ch as f32;
        let max_level_db = sanitize(max_level_db).clamp(-24.0, -0.5);
        // Stay at exact -16 LUFS down to -7 dB ceiling; scale gently below that so auto-level
        // doesn't slam constantly into a very low user ceiling.
        let target_lufs = (-16.0_f32).min(max_level_db - 9.0);
        let comp_thresh_db = (-14.0_f32).min(max_level_db - 5.0);
        let snr_ok = !denoiser_active || snr_db > -2.0;

        let mut offset = 0usize;
        while offset < frames {
            let n = (frames - offset).min(CONTROL_BLOCK);
            let inv_n = 1.0 / n as f32;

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
            *current_out_gain_lin =
                self.gain_smooth
                    .smooth(*current_out_gain_lin, target_out_gain_lin, n);

            let target_dyn_gain = if auto_level {
                self.lufs_mean_sq = self.lufs_coeff.integrate(self.lufs_mean_sq, k_mean_sq, n);
                let lufs = -0.691 + lin_sq_to_db(self.lufs_mean_sq);
                let activity_lufs = -0.691 + lin_sq_to_db(self.activity_mean_sq);

                if activity_lufs > -44.0 && lufs > -44.0 && snr_ok {
                    self.hold_samples_remaining = self.hold_samples_max;
                    let desired_gain_db = (target_lufs - lufs).clamp(-10.0, 12.0);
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
                    soft_knee_downward_gr_db(self.comp_env_db, comp_thresh_db, 2.5, 6.0);

                db_to_lin(self.level_gain_db + comp_gr_db) * (*current_out_gain_lin)
            } else {
                // Sample-rate-independent smooth glide back to unity (zero click on toggle).
                self.level_gain_db *= self.off_smooth.for_len(n);
                self.hold_samples_remaining = 0;
                self.comp_rms_sq = 0.0;
                self.comp_env_db = -60.0;
                db_to_lin(self.level_gain_db) * (*current_out_gain_lin)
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

        self.limiter.process_block(channels, max_level_db)
    }
}

pub struct VocalClarityProcessor {
    sample_rate: u32,
    hpf_channels: Vec<Biquad>,
    denoiser: DenoiserBank,
    eq_channels: Vec<ToneEqChannel>,
    dynamics: VocalDynamics,
    smoothed_clarity: f32,
    last_eq_clarity: f32,
    last_tone: VoiceTone,
    current_out_gain_lin: f32,
}

impl VocalClarityProcessor {
    pub fn with_params(sample_rate: u32, num_channels: usize, initial: VocalClarityParams) -> Self {
        let sr = sample_rate.max(8_000);
        let ch = num_channels.max(1);
        let clarity = sanitize(initial.clarity).clamp(0.0, 1.0);
        let tone = initial.voice_tone;
        let out_gain_db = sanitize(initial.output_gain_db).clamp(-12.0, 12.0);
        let max_level_db = sanitize(initial.max_level_db).clamp(-24.0, -0.5);

        let mut hpf_channels: Vec<Biquad> = (0..ch).map(|_| Biquad::identity()).collect();
        let mut eq_channels: Vec<ToneEqChannel> = (0..ch).map(|_| ToneEqChannel::new()).collect();
        let fc = hpf_cutoff_hz(tone, clarity);
        for hpf in &mut hpf_channels {
            hpf.set_high_pass(sr as f32, fc, std::f32::consts::FRAC_1_SQRT_2);
        }
        for eq in &mut eq_channels {
            eq.update(sr as f32, tone, clarity);
        }

        Self {
            sample_rate: sr,
            hpf_channels,
            denoiser: DenoiserBank::new(sr, ch),
            eq_channels,
            dynamics: VocalDynamics::new(sr as f32, ch, max_level_db),
            smoothed_clarity: clarity,
            last_eq_clarity: clarity,
            last_tone: tone,
            current_out_gain_lin: db_to_lin(out_gain_db),
        }
    }

    #[cfg(test)]
    pub fn new(sample_rate: u32, num_channels: usize) -> Self {
        Self::with_params(sample_rate, num_channels, VocalClarityParams::default())
    }

    fn ensure_config(&mut self, sample_rate: u32, num_channels: usize) {
        let sr = sample_rate.max(8_000);
        if sr != self.sample_rate {
            self.sample_rate = sr;
            let fc = hpf_cutoff_hz(self.last_tone, self.smoothed_clarity);
            for hpf in &mut self.hpf_channels {
                hpf.set_high_pass(sr as f32, fc, std::f32::consts::FRAC_1_SQRT_2);
            }
            for eq in &mut self.eq_channels {
                eq.update(sr as f32, self.last_tone, self.smoothed_clarity);
            }
            self.dynamics.set_sample_rate(sr as f32);
        }
        self.denoiser.ensure_channels(sr, num_channels);
        let fc = hpf_cutoff_hz(self.last_tone, self.smoothed_clarity);
        while self.hpf_channels.len() < num_channels {
            let mut hpf = Biquad::identity();
            hpf.set_high_pass(sr as f32, fc, std::f32::consts::FRAC_1_SQRT_2);
            self.hpf_channels.push(hpf);
        }
        while self.eq_channels.len() < num_channels {
            let mut eq = ToneEqChannel::new();
            eq.update(sr as f32, self.last_tone, self.smoothed_clarity);
            self.eq_channels.push(eq);
        }
        self.dynamics.ensure_channels(num_channels);
    }

    /// Processes audio buffers in-place. Returns the total introduced latency
    /// in nanoseconds (`denoiser_latency_ns + limiter_lookahead_latency_ns`).
    pub fn process(
        &mut self,
        sample_rate: u32,
        channels: &mut [&mut [f32]],
        params: VocalClarityParams,
    ) -> u64 {
        let num_ch = channels.len();
        if num_ch == 0 {
            return 0;
        }
        self.ensure_config(sample_rate, num_ch);

        let target_clarity = sanitize(params.clarity).clamp(0.0, 1.0);
        self.smoothed_clarity += (target_clarity - self.smoothed_clarity) * 0.35;
        if (target_clarity - self.smoothed_clarity).abs() < 0.001 {
            self.smoothed_clarity = target_clarity;
        }

        let c = self.smoothed_clarity;
        let tone = params.voice_tone;
        if (c - self.last_eq_clarity).abs() > 0.0005 || tone != self.last_tone {
            let fc = hpf_cutoff_hz(tone, c);
            for hpf in &mut self.hpf_channels[..num_ch] {
                hpf.set_high_pass(self.sample_rate as f32, fc, std::f32::consts::FRAC_1_SQRT_2);
            }
            for eq in &mut self.eq_channels[..num_ch] {
                eq.update(self.sample_rate as f32, tone, c);
            }
            self.last_eq_clarity = c;
            self.last_tone = tone;
        }

        // 1. Pre-Denoiser High-Pass Filter (removes rumble/plosives BEFORE neural inference).
        let hpf_mix = if c < 0.05 {
            (c / 0.05).clamp(0.0, 1.0)
        } else {
            1.0
        };
        for (ch_idx, buf) in channels.iter_mut().enumerate() {
            let hpf = &mut self.hpf_channels[ch_idx];
            if hpf_mix >= 1.0 {
                for sample in buf.iter_mut() {
                    *sample = hpf.process_sample(*sample);
                }
            } else {
                for sample in buf.iter_mut() {
                    let dry = sanitize(*sample);
                    let wet = hpf.process_sample(dry);
                    *sample = sanitize(dry + (wet - dry) * hpf_mix);
                }
            }
        }

        // 2. Smooth Continuous DeepFilterNet3 speech enhancement (0 ms when Off, 40 ms when active).
        let denoiser_latency_ns = self.denoiser.process(channels, params.noise_mode);
        let denoiser_active = denoiser_latency_ns > 0;
        let snr_db = self.denoiser.last_snr_db();

        // 3. Static Studio Voice Tone EQ (zero dynamic gain chattering).
        for (ch_idx, buf) in channels.iter_mut().enumerate() {
            let eq = &mut self.eq_channels[ch_idx];
            for sample in buf.iter_mut() {
                *sample = eq.process_sample(*sample, c);
            }
        }

        // 4. K-weighted LUFS auto-leveler, smooth 15 ms RMS compressor, and configurable 3 ms lookahead limiter.
        let gain_db = sanitize(params.output_gain_db).clamp(-12.0, 12.0);
        let target_gain_lin = db_to_lin(gain_db);
        let limiter_latency_ns = self.dynamics.process(
            channels,
            params.auto_level,
            denoiser_active,
            snr_db,
            target_gain_lin,
            &mut self.current_out_gain_lin,
            params.max_level_db,
        );

        denoiser_latency_ns + limiter_latency_ns
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn sine_wave(sr: u32, freq_hz: f32, amp: f32, len: usize, phase_offset: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (2.0 * PI * freq_hz * (i + phase_offset) as f32 / sr as f32).sin())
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

    fn measure_tone_gain_db(tone: VoiceTone, freq_hz: f32, clarity: f32) -> f32 {
        let sr = 48_000;
        let params = VocalClarityParams {
            clarity,
            voice_tone: tone,
            noise_mode: NoiseSuppressionMode::Off,
            auto_level: false,
            output_gain_db: 0.0,
            max_level_db: -5.0,
        };
        let mut proc = VocalClarityProcessor::with_params(sr, 1, params);
        let mut buf = sine_wave(sr, freq_hz, 0.08, sr as usize, 0);
        let in_rms = rms(&buf[24_000..]);
        for chunk in buf.chunks_mut(1024) {
            proc.process(sr, &mut [chunk], params);
        }
        db(rms(&buf[24_000..]) / in_rms)
    }

    #[test]
    fn fifo_stress_variable_chunk_sizes_mono_and_stereo() {
        let sr = 48_000;
        let params = VocalClarityParams {
            clarity: 0.65,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Balanced,
            auto_level: true,
            output_gain_db: 0.0,
            max_level_db: -5.0,
        };
        let chunk_sizes = [1, 7, 13, 128, 441, 480, 512, 960, 1024, 2048];

        let mut proc_mono = VocalClarityProcessor::new(sr, 2);
        let mut pos = 0usize;
        for round in 0..2 {
            for &sz in &chunk_sizes {
                let mut l = sine_wave(sr, 440.0, 0.15, sz, pos);
                let mut r = l.clone();
                pos += sz;
                let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
                let lat = proc_mono.process(sr, &mut chs, params);
                assert_eq!(lat, 43_000_000);
                for &s in chs[0].iter().chain(chs[1].iter()) {
                    assert!(
                        s.is_finite(),
                        "non-finite mono sample round {round} chunk {sz}"
                    );
                }
            }
        }

        let mut proc_st = VocalClarityProcessor::new(sr, 2);
        pos = 0;
        for round in 0..2 {
            for &sz in &chunk_sizes {
                let mut l = sine_wave(sr, 330.0, 0.15, sz, pos);
                let mut r = sine_wave(sr, 660.0, 0.12, sz, pos);
                pos += sz;
                let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
                let lat = proc_st.process(sr, &mut chs, params);
                assert_eq!(lat, 43_000_000);
                for &s in chs[0].iter().chain(chs[1].iter()) {
                    assert!(
                        s.is_finite(),
                        "non-finite stereo sample round {round} chunk {sz}"
                    );
                }
            }
        }
    }

    #[test]
    fn voice_tone_profiles_shape_spectrum_distinctly() {
        let nat_40 = measure_tone_gain_db(VoiceTone::Natural, 40.0, 1.0);
        let nat_280 = measure_tone_gain_db(VoiceTone::Natural, 280.0, 1.0);
        let nat_3000 = measure_tone_gain_db(VoiceTone::Natural, 3_000.0, 1.0);
        assert!(
            nat_40 < -12.0,
            "expected Natural 40 Hz cut < -12 dB, got {nat_40:.2} dB"
        );
        assert!(
            nat_3000 - nat_280 > 4.0,
            "expected Natural 3 kHz > 280 Hz tilt > 4 dB, got {:.2} dB",
            nat_3000 - nat_280
        );

        let bc_130 = measure_tone_gain_db(VoiceTone::Broadcast, 130.0, 1.0);
        let crisp_130 = measure_tone_gain_db(VoiceTone::Crisp, 130.0, 1.0);
        assert!(
            bc_130 > crisp_130 + 2.0,
            "expected Broadcast 130 Hz ({bc_130:.2}) warmer than Crisp ({crisp_130:.2})"
        );

        let crisp_3400 = measure_tone_gain_db(VoiceTone::Crisp, 3_400.0, 1.0);
        let smooth_3400 = measure_tone_gain_db(VoiceTone::Smooth, 3_400.0, 1.0);
        assert!(
            crisp_3400 > smooth_3400 + 2.5,
            "expected Crisp 3.4 kHz ({crisp_3400:.2}) brighter than Smooth ({smooth_3400:.2})"
        );

        let smooth_6500 = measure_tone_gain_db(VoiceTone::Smooth, 6_500.0, 1.0);
        let crisp_6500 = measure_tone_gain_db(VoiceTone::Crisp, 6_500.0, 1.0);
        assert!(
            smooth_6500 < crisp_6500 - 3.5,
            "expected Smooth 6.5 kHz ({smooth_6500:.2}) < Crisp ({crisp_6500:.2}) by > 3.5 dB"
        );
    }

    #[test]
    fn excited_voice_has_no_fan_or_arc_modulation() {
        let sr = 48_000;
        let len = sr as usize * 3;
        let raw: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.28 * (2.0 * PI * 140.0 * t).sin()
                    + 0.16 * (2.0 * PI * 280.0 * t).sin()
                    + 0.10 * (2.0 * PI * 700.0 * t).sin()
                    + 0.06 * (2.0 * PI * 3_200.0 * t).sin()
                    + 0.03 * (2.0 * PI * 6_500.0 * t).sin()
            })
            .collect();

        let win = 2_400usize;
        let steady_start = sr as usize * 2;
        let allowed = db_to_lin(DEFAULT_MAX_LEVEL_DB + 0.1);

        let mut buf_off = raw.clone();
        let mut proc_off = VocalClarityProcessor::new(sr, 1);
        let params_off = VocalClarityParams {
            clarity: 0.75,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Off,
            auto_level: true,
            output_gain_db: 0.0,
            max_level_db: DEFAULT_MAX_LEVEL_DB,
        };
        for chunk in buf_off.chunks_mut(480) {
            proc_off.process(sr, &mut [chunk], params_off);
        }
        let mut min_off = f32::INFINITY;
        let mut max_off = f32::NEG_INFINITY;
        for frame in buf_off[steady_start..].chunks(win) {
            let fdb = db(rms(frame));
            min_off = min_off.min(fdb);
            max_off = max_off.max(fdb);
        }
        let ripple_off = max_off - min_off;
        assert!(
            ripple_off < 0.25,
            "expected zero-chatter dynamics envelope (ripple < 0.25 dB), got {ripple_off:.3} dB"
        );
        let peak_off = buf_off.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(
            peak_off <= allowed,
            "expected peak <= -4.9 dBFS, got {peak_off}"
        );

        let mut buf = raw;
        let mut proc = VocalClarityProcessor::new(sr, 1);
        let params = VocalClarityParams {
            clarity: 0.75,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Balanced,
            auto_level: true,
            output_gain_db: 0.0,
            max_level_db: DEFAULT_MAX_LEVEL_DB,
        };
        for chunk in buf.chunks_mut(480) {
            proc.process(sr, &mut [chunk], params);
        }
        let frame_dbs: Vec<f32> = buf[steady_start..]
            .chunks(win)
            .map(|f| db(rms(f)))
            .collect();
        let max_step_db = frame_dbs
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0_f32, f32::max);
        let peak = buf.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(
            max_step_db < 0.5,
            "expected smooth DFN3 transitions (adjacent 50 ms step < 0.5 dB), got {max_step_db:.3} dB"
        );
        assert!(peak <= allowed, "expected peak <= -4.9 dBFS, got {peak}");
    }

    #[test]
    fn k_weighted_lufs_auto_leveler_boosts_quiet_speech_not_silence() {
        let sr = 48_000;
        let params = VocalClarityParams {
            clarity: 0.0,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Off,
            auto_level: true,
            output_gain_db: 0.0,
            max_level_db: DEFAULT_MAX_LEVEL_DB,
        };

        let mut proc_speech = VocalClarityProcessor::new(sr, 1);
        let amp_speech = db_to_lin(-30.0) * std::f32::consts::SQRT_2;
        let mut speech = sine_wave(sr, 350.0, amp_speech, sr as usize * 3, 0);
        let speech_in_rms = rms(&speech[sr as usize * 2..]);
        for chunk in speech.chunks_mut(1024) {
            proc_speech.process(sr, &mut [chunk], params);
        }
        let speech_boost_db = db(rms(&speech[sr as usize * 2..]) / speech_in_rms);
        assert!(
            speech_boost_db > 8.0,
            "expected quiet speech to be boosted > 8 dB toward -16 LUFS, got {speech_boost_db:.2} dB"
        );

        let mut proc_sil = VocalClarityProcessor::new(sr, 1);
        let amp_sil = db_to_lin(-65.0) * std::f32::consts::SQRT_2;
        let mut sil = sine_wave(sr, 350.0, amp_sil, sr as usize * 3, 0);
        let sil_in_rms = rms(&sil[sr as usize * 2..]);
        for chunk in sil.chunks_mut(1024) {
            proc_sil.process(sr, &mut [chunk], params);
        }
        let sil_boost_db = db(rms(&sil[sr as usize * 2..]) / sil_in_rms);
        assert!(
            sil_boost_db.abs() < 1.0,
            "expected -65 dBFS silence to stay unboosted, got {sil_boost_db:.2} dB"
        );
    }

    #[test]
    fn disabling_auto_level_glides_without_step_click() {
        let sr = 48_000;
        let on_params = VocalClarityParams {
            clarity: 0.0,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Off,
            auto_level: true,
            output_gain_db: 0.0,
            max_level_db: DEFAULT_MAX_LEVEL_DB,
        };
        let off_params = VocalClarityParams {
            auto_level: false,
            ..on_params
        };
        let mut proc = VocalClarityProcessor::with_params(sr, 1, on_params);
        let amp = db_to_lin(-28.0) * std::f32::consts::SQRT_2;
        let mut warm = sine_wave(sr, 350.0, amp, sr as usize * 3, 0);
        for chunk in warm.chunks_mut(480) {
            proc.process(sr, &mut [chunk], on_params);
        }
        let level_before_off = proc.dynamics.level_gain_db;
        assert!(
            level_before_off > 6.0,
            "expected active boost > 6 dB, got {level_before_off:.2}"
        );

        let mut tail = sine_wave(sr, 350.0, amp, sr as usize / 2, 0);
        let first_block = &mut tail[..16];
        proc.process(sr, &mut [first_block], off_params);
        let level_after_16 = proc.dynamics.level_gain_db;
        assert!(
            level_after_16 < level_before_off && level_after_16 > level_before_off - 0.5,
            "expected smooth glide after 16 samples: {level_before_off:.3} -> {level_after_16:.3}"
        );

        for chunk in tail[16..].chunks_mut(480) {
            proc.process(sr, &mut [chunk], off_params);
        }
        assert!(
            proc.dynamics.level_gain_db.abs() < 0.25,
            "expected auto-level gain relaxed near 0 dB after 0.5 s, got {:.3} dB",
            proc.dynamics.level_gain_db
        );
    }

    #[test]
    fn lookahead_limiter_catches_sudden_transient_every_sample() {
        let sr = 48_000;
        let mut proc = VocalClarityProcessor::new(sr, 2);
        let params = VocalClarityParams {
            clarity: 0.7,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Off,
            auto_level: true,
            output_gain_db: 12.0,
            max_level_db: DEFAULT_MAX_LEVEL_DB,
        };

        let mut l = vec![0.0_f32; 2_400];
        let mut r = vec![0.0_f32; 2_400];
        l.extend(sine_wave(sr, 500.0, 4.0, 24_000, 0));
        r.extend(sine_wave(sr, 500.0, 4.0, 24_000, 0));

        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            let lat = proc.process(sr, &mut chs, params);
            assert_eq!(lat, 3_000_000);
        }

        let max_abs = l
            .iter()
            .chain(r.iter())
            .fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(
            max_abs <= db_to_lin(DEFAULT_MAX_LEVEL_DB + 0.1),
            "expected 3 ms lookahead limiter to bound every sample <= -4.9 dBFS, got {max_abs}"
        );
    }

    #[test]
    fn configurable_max_level_enforces_custom_ceiling() {
        let sr = 48_000;
        for ceiling_db in [-5.0_f32, -6.0, -12.0] {
            let params = VocalClarityParams {
                clarity: 0.5,
                voice_tone: VoiceTone::Natural,
                noise_mode: NoiseSuppressionMode::Off,
                auto_level: true,
                output_gain_db: 12.0,
                max_level_db: ceiling_db,
            };
            let mut proc = VocalClarityProcessor::with_params(sr, 2, params);
            let mut l = vec![0.0_f32; 1_200];
            let mut r = vec![0.0_f32; 1_200];
            l.extend(sine_wave(sr, 440.0, 2.5, sr as usize, 0));
            r.extend(sine_wave(sr, 520.0, 2.5, sr as usize, 0));

            for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
                let mut chs: [&mut [f32]; 2] = [cl, cr];
                proc.process(sr, &mut chs, params);
            }
            let peak = l
                .iter()
                .chain(r.iter())
                .fold(0.0_f32, |m, &x| m.max(x.abs()));
            let allowed = db_to_lin(ceiling_db + 0.1);
            assert!(
                peak <= allowed,
                "ceiling_db={ceiling_db}: peak {peak:.5} ({:.2} dBFS) exceeded {allowed:.5}",
                db(peak)
            );
        }
    }

    #[test]
    fn deepfilternet3_attenuates_steady_white_noise() {
        let sr = 48_000;
        let len = sr as usize * 2;
        let mut seed: u64 = 0x1234_5678_9abc_def0;
        let noise: Vec<f32> = (0..len)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let u = ((seed >> 33) as f32) / (u32::MAX as f32 / 2.0);
                (u * 2.0 - 1.0) * 0.05
            })
            .collect();
        let in_rms = rms(&noise[sr as usize..]);

        for mode in [NoiseSuppressionMode::Balanced, NoiseSuppressionMode::Strong] {
            let mut proc = VocalClarityProcessor::new(sr, 1);
            let mut buf = noise.clone();
            let params = VocalClarityParams {
                clarity: 0.0,
                voice_tone: VoiceTone::Natural,
                noise_mode: mode,
                auto_level: false,
                output_gain_db: 0.0,
                max_level_db: DEFAULT_MAX_LEVEL_DB,
            };
            for chunk in buf.chunks_mut(480) {
                proc.process(sr, &mut [chunk], params);
            }
            let reduction_db = db(rms(&buf[sr as usize..]) / in_rms);
            assert!(
                reduction_db < -12.0,
                "expected DeepFilterNet3 {mode:?} noise reduction < -12 dB, got {reduction_db:.2} dB"
            );
        }
    }

    #[test]
    fn hostile_inputs_and_rapid_toggles_stay_finite() {
        let sr = 48_000;
        let mut proc = VocalClarityProcessor::new(sr, 2);
        let modes = [
            NoiseSuppressionMode::Off,
            NoiseSuppressionMode::Light,
            NoiseSuppressionMode::Balanced,
            NoiseSuppressionMode::Strong,
        ];
        let tones = [
            VoiceTone::Natural,
            VoiceTone::Broadcast,
            VoiceTone::Crisp,
            VoiceTone::Smooth,
        ];

        for i in 0..40 {
            let mut l = vec![0.1; 256];
            let mut r = vec![-0.1; 256];
            l[0] = f32::NAN;
            l[1] = f32::INFINITY;
            r[2] = f32::NEG_INFINITY;
            l[3] = 1.0e20;
            r[4] = -1.0e20;
            let params = VocalClarityParams {
                clarity: if i % 2 == 0 { 0.0 } else { 1.0 },
                voice_tone: tones[i % tones.len()],
                noise_mode: modes[i % modes.len()],
                auto_level: i % 3 == 0,
                output_gain_db: if i % 2 == 0 { -12.0 } else { 12.0 },
                max_level_db: if i % 2 == 0 { -5.0 } else { -12.0 },
            };
            let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
            proc.process(sr, &mut chs, params);
            for &s in chs[0].iter().chain(chs[1].iter()) {
                assert!(s.is_finite(), "non-finite sample on hostile iter {i}");
            }
        }
    }

    #[test]
    fn suppression_bypass_is_zero_latency_and_preserves_stereo() {
        let mut bank = DenoiserBank::new(48_000, 2);
        let mut left = vec![0.0; 4_800];
        let mut right = left.clone();
        left[100] = 0.4;
        right[200] = -0.3;
        for (l, r) in left.chunks_mut(137).zip(right.chunks_mut(137)) {
            let mut channels: [&mut [f32]; 2] = [l, r];
            assert_eq!(bank.process(&mut channels, NoiseSuppressionMode::Off), 0);
        }
        assert_eq!(left[100], 0.4);
        assert_eq!(right[200], -0.3);
        assert_eq!(left.iter().filter(|&&x| x != 0.0).count(), 1);
        assert_eq!(right.iter().filter(|&&x| x != 0.0).count(), 1);
    }

    #[test]
    fn suppression_switches_keep_latency_and_channel_history() {
        let mut bank = DenoiserBank::new(48_000, 2);
        for (i, mode) in [
            NoiseSuppressionMode::Off,
            NoiseSuppressionMode::Balanced,
            NoiseSuppressionMode::Strong,
            NoiseSuppressionMode::Off,
        ]
        .into_iter()
        .enumerate()
        {
            let mut left = sine_wave(48_000, 300.0, 0.1, 4_800, i * 4_800);
            let mut right = if i == 0 {
                left.clone()
            } else {
                sine_wave(48_000, 700.0, 0.1, 4_800, i * 4_800)
            };
            let mut last_lat = 0;
            for (l, r) in left.chunks_mut(137).zip(right.chunks_mut(137)) {
                let mut channels: [&mut [f32]; 2] = [l, r];
                last_lat = bank.process(&mut channels, mode);
            }
            let expected_lat = if mode.is_active() { 40_000_000 } else { 0 };
            assert_eq!(last_lat, expected_lat);
            assert!(left.iter().chain(&right).all(|x| x.is_finite()));
            if i > 0 {
                assert_ne!(&left[3_000..], &right[3_000..]);
            }
        }
    }

    #[test]
    fn resampled_active_denoiser_is_independent_of_callback_size() {
        let sr = 44_100;
        let mut whole = sine_wave(sr, 440.0, 0.2, 12_345, 0);
        let mut chunked = whole.clone();
        let mut first = DenoiserBank::new(sr, 1);
        let mut second = DenoiserBank::new(sr, 1);
        first.process(&mut [&mut whole], NoiseSuppressionMode::Light);
        for chunk in chunked.chunks_mut(137) {
            second.process(&mut [chunk], NoiseSuppressionMode::Light);
        }
        let max_diff = whole
            .iter()
            .zip(chunked.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff < 1.0e-5,
            "resampled active denoiser diverged across chunk sizes: max_diff={max_diff}"
        );
        assert!(
            rms(&chunked[4_000..]) > 0.01,
            "expected finite audible resampled output, got rms={}",
            rms(&chunked[4_000..])
        );
    }

    #[test]
    fn auto_level_holds_during_short_pause_and_relaxes_after_long_silence() {
        let sr = 48_000;
        let params = VocalClarityParams {
            clarity: 0.0,
            voice_tone: VoiceTone::Natural,
            noise_mode: NoiseSuppressionMode::Off,
            auto_level: true,
            output_gain_db: 0.0,
            max_level_db: DEFAULT_MAX_LEVEL_DB,
        };
        let mut processor = VocalClarityProcessor::new(sr, 1);
        let mut speech = sine_wave(sr, 350.0, 0.04, sr as usize * 3, 0);
        for chunk in speech.chunks_mut(480) {
            processor.process(sr, &mut [chunk], params);
        }
        let speech_boost_db =
            db(rms(&speech[sr as usize * 2..]) / rms(&sine_wave(sr, 350.0, 0.04, sr as usize, 0)));

        let mut short_pause = sine_wave(sr, 350.0, 0.0005, sr as usize / 2, 0);
        let short_in_rms = rms(&short_pause[sr as usize / 4..]);
        for chunk in short_pause.chunks_mut(480) {
            processor.process(sr, &mut [chunk], params);
        }
        let short_boost_db = db(rms(&short_pause[sr as usize / 4..]) / short_in_rms);
        assert!(
            short_boost_db > speech_boost_db - 2.0,
            "expected short pause to hold boost near {speech_boost_db:.2} dB, got {short_boost_db:.2} dB"
        );

        let mut long_silence = sine_wave(sr, 350.0, 0.0005, sr as usize * 15, 0);
        let long_in_rms = rms(&long_silence[sr as usize * 14..]);
        for chunk in long_silence.chunks_mut(480) {
            processor.process(sr, &mut [chunk], params);
        }
        let long_boost_db = db(rms(&long_silence[sr as usize * 14..]) / long_in_rms);
        assert!(
            long_boost_db.abs() < 3.0,
            "expected long silence boost to relax near 0 dB, got {long_boost_db:.2} dB"
        );
    }

    #[test]
    #[ignore]
    fn bench_realtime_factor() {
        let sr = 48_000;
        let mut proc = VocalClarityProcessor::new(sr, 2);
        let params = VocalClarityParams::default();
        let mut l = sine_wave(sr, 220.0, 0.12, sr as usize, 0);
        let mut r = l.clone();

        for (cl, cr) in l[..4_800].chunks_mut(480).zip(r[..4_800].chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }

        let start = std::time::Instant::now();
        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let elapsed = start.elapsed();
        println!(
            "Vocal Clarity 1.0s 48 kHz stereo (DFN3 Balanced + full DSP): {:.3} ms ({:.3}% of 1 core)",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 100.0
        );
        assert!(
            elapsed.as_millis() < 20,
            "real-time factor too high: {elapsed:?}"
        );
    }

    #[test]
    #[ignore]
    fn bench_realtime_factor_independent_stereo() {
        let sr = 48_000;
        let mut proc = VocalClarityProcessor::new(sr, 2);
        let params = VocalClarityParams::default();
        let mut l = sine_wave(sr, 220.0, 0.12, sr as usize, 0);
        let mut r = sine_wave(sr, 330.0, 0.11, sr as usize, 0);

        for (cl, cr) in l[..4_800].chunks_mut(480).zip(r[..4_800].chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }

        let start = std::time::Instant::now();
        for (cl, cr) in l.chunks_mut(480).zip(r.chunks_mut(480)) {
            let mut chs: [&mut [f32]; 2] = [cl, cr];
            proc.process(sr, &mut chs, params);
        }
        let elapsed = start.elapsed();
        println!(
            "Vocal Clarity 1.0s 48 kHz independent stereo (2x DFN3 Balanced): {:.3} ms ({:.3}% of 1 core)",
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 100.0
        );
        assert!(
            elapsed.as_millis() < 40,
            "independent stereo real-time factor too high: {elapsed:?}"
        );
    }
}
