//! Pure-Rust DeepFilterNet3 denoiser (`dfn3_rs`) with zero-alloc double-buffered
//! 10 ms FIFO framing, lazy stereo/resampler allocation, sample-aligned attenuation
//! transitions, and optional linear resampling fallback when OBS is not at 48 kHz.

use std::collections::VecDeque;
use std::time::Duration;

use dfn3_rs::{Denoiser, FRAME_SIZE, SAMPLE_RATE};

use super::biquad::sanitize;

pub const DFN3_SAMPLE_RATE: u32 = SAMPLE_RATE;
pub const DFN3_FRAME_SIZE: usize = FRAME_SIZE;
/// 10 ms FIFO framing delay + 30 ms DeepFilterNet3 algorithmic delay.
pub const DFN3_TOTAL_LATENCY_NS: u64 = 40_000_000;

const CROSSFADE_MS: f32 = 10.0;
const ATTEN_RAMP_MS: u64 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum NoiseSuppressionMode {
    Off = 0,
    Light = 1,
    Balanced = 2,
    Strong = 3,
}

impl NoiseSuppressionMode {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Off,
            1 => Self::Light,
            2 => Self::Balanced,
            3 => Self::Strong,
            _ => Self::Balanced,
        }
    }

    pub fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    fn attenuation_limit_db(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Light => 12.0,
            Self::Balanced => 20.0,
            Self::Strong => 35.0,
        }
    }
}

struct LinearResampler {
    phase: u64,
    prev: f32,
}

impl LinearResampler {
    fn new() -> Self {
        Self {
            phase: 0,
            prev: 0.0,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    /// Interpolate between the previous and current samples. Keeping an
    /// integer phase makes output independent of the audio callback size.
    fn process(&mut self, input: &[f32], src_rate: u32, dst_rate: u32, out: &mut Vec<f32>) {
        out.clear();
        let src_rate = u64::from(src_rate);
        let dst_rate = u64::from(dst_rate);
        for &sample in input {
            let sample = sanitize(sample);
            while self.phase < dst_rate {
                let fraction = self.phase as f32 / dst_rate as f32;
                out.push(self.prev + (sample - self.prev) * fraction);
                self.phase += src_rate;
            }
            self.phase -= dst_rate;
            self.prev = sample;
        }
    }
}

struct ChannelDenoiser {
    state: Box<Denoiser>,
    /// Inline zero-alloc double-buffered 480-sample FIFO (exact 10 ms framing delay).
    frame_buf: [f32; DFN3_FRAME_SIZE],
    output_buf: [f32; DFN3_FRAME_SIZE],
    frame_pos: usize,
    snr_db: f32,
    configured_db: Option<f32>,
    to_48k: LinearResampler,
    from_48k: LinearResampler,
    // Lazily allocated only if OBS is NOT running at 48 kHz.
    rs_in: Vec<f32>,
    rs_out: Vec<f32>,
    rs_back: Vec<f32>,
    resampled_output: VecDeque<f32>,
}

impl ChannelDenoiser {
    fn new() -> Self {
        let mut state = Box::new(Denoiser::new());
        // Keep ERB + deep filtering continuously active across the model's full
        // [-15, +35] dB LSNR range so excited speech never hard-toggles stages.
        state.set_thresholds(-20.0, 40.0, 40.0);
        let initial_db = NoiseSuppressionMode::Balanced.attenuation_limit_db();
        state.set_attenuation_limit(initial_db);

        Self {
            state,
            frame_buf: [0.0; DFN3_FRAME_SIZE],
            output_buf: [0.0; DFN3_FRAME_SIZE],
            frame_pos: 0,
            snr_db: 20.0,
            configured_db: None,
            to_48k: LinearResampler::new(),
            from_48k: LinearResampler::new(),
            rs_in: Vec::new(),
            rs_out: Vec::new(),
            rs_back: Vec::new(),
            resampled_output: VecDeque::new(),
        }
    }

    fn reset(&mut self, mode: NoiseSuppressionMode) {
        let db = if mode.is_active() {
            mode.attenuation_limit_db()
        } else {
            NoiseSuppressionMode::Balanced.attenuation_limit_db()
        };
        self.state.set_thresholds(-20.0, 40.0, 40.0);
        self.state.set_attenuation_limit(db);
        self.state.reset();
        self.configured_db = None;
        self.frame_buf.fill(0.0);
        self.output_buf.fill(0.0);
        self.frame_pos = 0;
        self.snr_db = 20.0;
        self.to_48k.reset();
        self.from_48k.reset();
        self.rs_in.clear();
        self.rs_out.clear();
        self.rs_back.clear();
        self.resampled_output.clear();
    }

    fn update_mode(&mut self, mode: NoiseSuppressionMode) {
        let target_db = mode.attenuation_limit_db();
        match self.configured_db {
            None => self.state.set_attenuation_limit(target_db),
            Some(previous) if (target_db - previous).abs() > 0.01 => self
                .state
                .set_attenuation_limit_smooth(target_db, Duration::from_millis(ATTEN_RAMP_MS)),
            Some(_) => return,
        }
        self.configured_db = Some(target_db);
    }

    fn run_frame(&mut self, mode: NoiseSuppressionMode) {
        self.update_mode(mode);
        let raw_snr = sanitize(self.state.process_frame(&mut self.frame_buf)).clamp(-20.0, 40.0);
        if raw_snr > self.snr_db {
            self.snr_db = 0.35 * raw_snr + 0.65 * self.snr_db;
        } else {
            self.snr_db = 0.15 * raw_snr + 0.85 * self.snr_db;
        }
        for out in &mut self.frame_buf {
            *out = sanitize(*out);
        }
        std::mem::swap(&mut self.frame_buf, &mut self.output_buf);
        self.frame_pos = 0;
    }

    fn process_48k_inplace(&mut self, samples: &mut [f32], mode: NoiseSuppressionMode) {
        let mut offset = 0usize;
        let len = samples.len();
        while offset < len {
            let pos = self.frame_pos;
            let take = (len - offset).min(DFN3_FRAME_SIZE - pos);
            let slice = &mut samples[offset..offset + take];
            let in_dst = &mut self.frame_buf[pos..pos + take];
            let out_src = &self.output_buf[pos..pos + take];
            for k in 0..take {
                let in_s = sanitize(slice[k]).clamp(-16.0, 16.0);
                slice[k] = out_src[k];
                in_dst[k] = in_s;
            }
            self.frame_pos = pos + take;
            if self.frame_pos == DFN3_FRAME_SIZE {
                self.run_frame(mode);
            }
            offset += take;
        }
    }

    fn process_resampled_inplace(
        &mut self,
        samples: &mut [f32],
        sample_rate: u32,
        mode: NoiseSuppressionMode,
    ) {
        let sr = sample_rate;
        self.to_48k
            .process(samples, sr, DFN3_SAMPLE_RATE, &mut self.rs_in);
        let mut rs_out = std::mem::take(&mut self.rs_out);
        rs_out.clear();
        rs_out.extend_from_slice(&self.rs_in);
        self.process_48k_inplace(&mut rs_out, mode);
        self.from_48k
            .process(&rs_out, DFN3_SAMPLE_RATE, sr, &mut self.rs_back);
        self.rs_out = rs_out;

        self.resampled_output.extend(self.rs_back.iter().copied());
        for sample in samples {
            *sample = self.resampled_output.pop_front().unwrap_or(0.0);
        }
    }
}

pub struct DenoiserBank {
    sample_rate: u32,
    /// Lazily allocates `channels[1..]` only if true stereo (L != R) or >2 ch is seen.
    channels: Vec<Option<ChannelDenoiser>>,
    fade_pos: u32,
    fade_len: u32,
    was_active: bool,
    true_stereo_seen: bool,
    identical_silent_frames: usize,
    last_snr_db: f32,
    scratch: Vec<f32>,
}

impl DenoiserBank {
    fn calc_fade_len(sample_rate: u32) -> u32 {
        ((sample_rate.max(8_000) as f32 * CROSSFADE_MS) / 1000.0).round() as u32
    }

    pub fn new(sample_rate: u32, num_channels: usize) -> Self {
        let sr = sample_rate.max(8_000);
        let n = num_channels.max(1);
        let mut channels = Vec::with_capacity(n);
        channels.push(Some(ChannelDenoiser::new()));
        for _ in 1..n {
            channels.push(None);
        }
        Self {
            sample_rate: sr,
            channels,
            fade_pos: 0,
            fade_len: Self::calc_fade_len(sr).max(1),
            was_active: false,
            true_stereo_seen: false,
            identical_silent_frames: 0,
            last_snr_db: 20.0,
            scratch: Vec::new(),
        }
    }

    pub fn ensure_channels(&mut self, sample_rate: u32, num_channels: usize) {
        let sr = sample_rate.max(8_000);
        if sr != self.sample_rate {
            self.sample_rate = sr;
            self.fade_len = Self::calc_fade_len(sr).max(1);
            self.reset();
        }
        while self.channels.len() < num_channels {
            self.channels.push(None);
        }
    }

    pub fn reset(&mut self) {
        for ch in self.channels.iter_mut().flatten() {
            ch.reset(NoiseSuppressionMode::Balanced);
        }
        self.fade_pos = 0;
        self.was_active = false;
        self.true_stereo_seen = false;
        self.identical_silent_frames = 0;
        self.last_snr_db = 20.0;
    }

    /// Smoothed local SNR estimate, or 20 dB when suppression is bypassed.
    #[inline]
    pub fn last_snr_db(&self) -> f32 {
        self.last_snr_db
    }

    #[inline]
    fn is_identical_stereo(channels: &[&mut [f32]]) -> bool {
        if channels.len() != 2 || channels[0].len() != channels[1].len() {
            return false;
        }
        channels[0]
            .iter()
            .zip(channels[1].iter())
            .all(|(&l, &r)| (l - r).abs() <= 1.0e-6)
    }

    #[inline]
    fn is_silent_slice(samples: &[f32]) -> bool {
        samples.iter().all(|&s| s.abs() < 1.0e-4)
    }

    #[cfg(test)]
    pub fn is_true_stereo_active(&self) -> bool {
        self.true_stereo_seen
    }

    #[inline]
    fn apply_crossfade(
        samples: &mut [f32],
        dry_buf: &[f32],
        start_pos: u32,
        fade_len: u32,
        active: bool,
    ) -> u32 {
        let mut pos = start_pos;
        let inv_len = 1.0 / fade_len as f32;
        for (out, &dry) in samples.iter_mut().zip(dry_buf.iter()) {
            if active && pos < fade_len {
                pos += 1;
            } else if !active && pos > 0 {
                pos -= 1;
            }
            let m = pos as f32 * inv_len;
            *out = dry + (*out - dry) * m;
        }
        pos
    }

    fn channel_mut(&mut self, idx: usize, mode: NoiseSuppressionMode) -> &mut ChannelDenoiser {
        while self.channels.len() <= idx {
            self.channels.push(None);
        }
        let slot = &mut self.channels[idx];
        if slot.is_none() {
            let mut d = ChannelDenoiser::new();
            d.update_mode(mode);
            *slot = Some(d);
        }
        slot.as_mut().expect("channel initialized")
    }

    /// Processes all channels in-place. Returns latency introduced in nanoseconds
    /// (`0` when bypassed in `Off` mode).
    pub fn process(&mut self, channels: &mut [&mut [f32]], mode: NoiseSuppressionMode) -> u64 {
        let active = mode.is_active();

        if active && !self.was_active {
            for ch in self.channels.iter_mut().flatten() {
                ch.reset(mode);
            }
            self.was_active = true;
            self.true_stereo_seen = false;
        }

        // True zero-latency, zero-CPU bypass when Off and fully faded out.
        if !active && self.fade_pos == 0 {
            self.was_active = false;
            self.last_snr_db = 20.0;
            return 0;
        }

        let latency_ns = if self.sample_rate == DFN3_SAMPLE_RATE {
            DFN3_TOTAL_LATENCY_NS
        } else {
            DFN3_TOTAL_LATENCY_NS
                + 1_000_000_000 / u64::from(self.sample_rate)
                + 1_000_000_000 / u64::from(DFN3_SAMPLE_RATE)
        };

        let frames = channels.first().map(|c| c.len()).unwrap_or(0);
        if frames == 0 {
            return if active { latency_ns } else { 0 };
        }

        let start_pos = self.fade_pos;
        let fade_len = self.fade_len;
        let target_pos = if active { fade_len } else { 0 };
        let need_fade = start_pos != target_pos;
        let process_mode = if active {
            mode
        } else {
            NoiseSuppressionMode::Balanced
        };
        let sr = self.sample_rate;

        // Mono-on-stereo fast path: keeps only 1 DeepFilterNet3 instance & cuts CPU in half.
        // Recovers automatically ONLY after >= 1.0 s of sustained identical silence so there is
        // zero audible discontinuity when switching back from dual-channel processing.
        if channels.len() == 2 && self.true_stereo_seen {
            if Self::is_identical_stereo(channels) && Self::is_silent_slice(channels[0]) {
                self.identical_silent_frames = self.identical_silent_frames.saturating_add(frames);
                if self.identical_silent_frames >= self.sample_rate as usize {
                    self.true_stereo_seen = false;
                    self.identical_silent_frames = 0;
                }
            } else {
                self.identical_silent_frames = 0;
            }
        }
        let use_mono_fast_path = if channels.len() == 2 && !self.true_stereo_seen {
            if Self::is_identical_stereo(channels) {
                true
            } else {
                self.true_stereo_seen = true;
                self.identical_silent_frames = 0;
                if let Some(ch1) = self.channels.get_mut(1).and_then(Option::as_mut) {
                    ch1.reset(process_mode);
                }
                false
            }
        } else {
            false
        };

        let mut end_pos = start_pos;
        let max_snr = if use_mono_fast_path {
            if need_fade {
                self.scratch.clear();
                self.scratch.extend_from_slice(channels[0]);
            }

            let ch0 = self.channel_mut(0, process_mode);
            if sr == DFN3_SAMPLE_RATE {
                ch0.process_48k_inplace(channels[0], process_mode);
            } else {
                ch0.process_resampled_inplace(channels[0], sr, process_mode);
            }
            let snr0 = ch0.snr_db;

            if need_fade {
                end_pos =
                    Self::apply_crossfade(channels[0], &self.scratch, start_pos, fade_len, active);
            }

            let (first, rest) = channels.split_at_mut(1);
            rest[0].copy_from_slice(first[0]);
            snr0
        } else {
            let mut best_snr = -20.0_f32;
            for (idx, samples) in channels.iter_mut().enumerate() {
                if need_fade {
                    self.scratch.clear();
                    self.scratch.extend_from_slice(samples);
                }

                let channel = self.channel_mut(idx, process_mode);
                if sr == DFN3_SAMPLE_RATE {
                    channel.process_48k_inplace(samples, process_mode);
                } else {
                    channel.process_resampled_inplace(samples, sr, process_mode);
                }
                let snr_i = channel.snr_db;

                if need_fade {
                    end_pos =
                        Self::apply_crossfade(samples, &self.scratch, start_pos, fade_len, active);
                }

                best_snr = best_snr.max(snr_i);
            }
            best_snr
        };

        self.fade_pos = end_pos;

        if !active && self.fade_pos == 0 {
            self.was_active = false;
            self.last_snr_db = 20.0;
            return 0;
        }

        self.last_snr_db = max_snr;
        latency_ns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enhanced_path_stft_is_sample_aligned_with_dry_path() {
        let mut channel = ChannelDenoiser::new();
        // Force the dependency to use unmodified spectra through its STFT.
        channel.state.set_thresholds(-1000.0, -1000.0, -1000.0);
        let input: Vec<f32> = (0..24_000)
            .map(|i| 0.1 * (i as f32 * 0.057).sin() + 0.04 * (i as f32 * 0.31).sin())
            .collect();
        let mut output = input.clone();
        for chunk in output.chunks_mut(1024) {
            channel.process_48k_inplace(chunk, NoiseSuppressionMode::Strong);
        }
        let delay = DFN3_FRAME_SIZE + dfn3_rs::ALGORITHM_DELAY;
        let max_error = output[delay + 2_400..]
            .iter()
            .zip(input[2_400..].iter())
            .map(|(actual, expected)| (actual - expected).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_error < 0.0001,
            "enhanced STFT alignment error {max_error}"
        );
    }

    #[test]
    fn mono_bus_keeps_second_denoiser_lazy() {
        let mut bank = DenoiserBank::new(48_000, 2);
        assert!(bank.channels[0].is_some());
        assert!(bank.channels[1].is_none());

        let mut l = vec![0.1_f32; 960];
        let mut r = l.clone();
        let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
        bank.process(&mut chs, NoiseSuppressionMode::Balanced);
        assert!(
            bank.channels[1].is_none(),
            "mono-on-stereo should not allocate ch1"
        );

        r[0] = -0.2;
        let mut chs2: [&mut [f32]; 2] = [&mut l, &mut r];
        bank.process(&mut chs2, NoiseSuppressionMode::Balanced);
        assert!(
            bank.channels[1].is_some(),
            "true stereo should lazily allocate ch1"
        );
    }

    #[test]
    fn true_stereo_recovers_only_after_one_second_of_identical_silence() {
        let mut bank = DenoiserBank::new(48_000, 2);
        let mut l = vec![0.1_f32; 960];
        let mut r = vec![-0.1_f32; 960];
        let mut chs: [&mut [f32]; 2] = [&mut l, &mut r];
        bank.process(&mut chs, NoiseSuppressionMode::Balanced);
        assert!(bank.is_true_stereo_active());

        // Non-silent identical audio must NOT drop out of true-stereo mode mid-speech.
        for _ in 0..60 {
            let mut sl = vec![0.05_f32; 960];
            let mut sr = sl.clone();
            let mut pair: [&mut [f32]; 2] = [&mut sl, &mut sr];
            bank.process(&mut pair, NoiseSuppressionMode::Balanced);
        }
        assert!(bank.is_true_stereo_active());

        // >= 1.0 s of identical silence (50 * 960 = 48,000 samples) recovers fast path cleanly.
        for _ in 0..50 {
            let mut zl = vec![0.0_f32; 960];
            let mut zr = vec![0.0_f32; 960];
            let mut pair: [&mut [f32]; 2] = [&mut zl, &mut zr];
            bank.process(&mut pair, NoiseSuppressionMode::Balanced);
        }
        assert!(!bank.is_true_stereo_active());
    }
}
