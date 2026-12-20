//! Direct Form II Transposed biquad filters using the RBJ Audio EQ Cookbook
//! plus ITU-R BS.1770-4 K-weighting filters for loudness tracking.

use std::f32::consts::PI;

#[inline]
pub fn sanitize(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < 1.0e-20 || !x.is_finite() {
        0.0
    } else {
        x
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        Self::identity()
    }
}

impl Biquad {
    pub const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    pub fn process_sample(&mut self, input: f32) -> f32 {
        let x = sanitize(input);
        let y = self.b0 * x + self.z1;
        let z1 = self.b1 * x - self.a1 * y + self.z2;
        let z2 = self.b2 * x - self.a2 * y;
        self.z1 = flush_denormal(z1);
        self.z2 = flush_denormal(z2);
        sanitize(y)
    }

    pub fn set_high_pass(&mut self, sample_rate: f32, freq_hz: f32, q: f32) {
        let sr = sample_rate.max(8_000.0);
        let fc = freq_hz.clamp(10.0, sr * 0.45);
        let q = q.max(0.1);
        let w0 = 2.0 * PI * fc / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_low_pass(&mut self, sample_rate: f32, freq_hz: f32, q: f32) {
        let sr = sample_rate.max(8_000.0);
        let fc = freq_hz.clamp(10.0, sr * 0.45);
        let q = q.max(0.1);
        let w0 = 2.0 * PI * fc / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = (1.0 - cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_peaking(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        let sr = sample_rate.max(8_000.0);
        let fc = freq_hz.clamp(20.0, sr * 0.45);
        let q = q.max(0.1);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    pub fn set_high_shelf(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        let sr = sample_rate.max(8_000.0);
        let fc = freq_hz.clamp(100.0, sr * 0.45);
        let q = q.max(0.1);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * fc / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let sqrt_a_2_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + sqrt_a_2_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - sqrt_a_2_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + sqrt_a_2_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - sqrt_a_2_alpha;

        self.set_normalized(b0, b1, b2, a0, a1, a2);
    }

    /// ITU-R BS.1770-4 K-weighting stage 1 (acoustic head-model high-shelf).
    pub fn set_k_weighting_shelf(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0) as f64;
        let f0 = 1_681.974_450_955_533_f64;
        let gain_db = 3.999_843_853_973_347_f64;
        let q = 0.707_175_236_955_419_6_f64;

        let k = (std::f64::consts::PI * f0 / sr).tan();
        let vh = 10.0_f64.powf(gain_db / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let k2 = k * k;
        let a0 = 1.0 + k / q + k2;

        self.b0 = ((vh + vb * k / q + k2) / a0) as f32;
        self.b1 = (2.0 * (k2 - vh) / a0) as f32;
        self.b2 = ((vh - vb * k / q + k2) / a0) as f32;
        self.a1 = (2.0 * (k2 - 1.0) / a0) as f32;
        self.a2 = ((1.0 - k / q + k2) / a0) as f32;
    }

    /// ITU-R BS.1770-4 K-weighting stage 2 (revised low-frequency B-weighting high-pass).
    pub fn set_k_weighting_highpass(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8_000.0) as f64;
        let f0 = 38.135_470_876_024_44_f64;
        let q = 0.500_327_037_323_877_3_f64;

        let k = (std::f64::consts::PI * f0 / sr).tan();
        let k2 = k * k;
        let a0 = 1.0 + k / q + k2;

        self.b0 = 1.0;
        self.b1 = -2.0;
        self.b2 = 1.0;
        self.a1 = (2.0 * (k2 - 1.0) / a0) as f32;
        self.a2 = ((1.0 - k / q + k2) / a0) as f32;
    }

    #[inline]
    fn set_normalized(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv_a0 = 1.0 / a0;
        self.b0 = b0 * inv_a0;
        self.b1 = b1 * inv_a0;
        self.b2 = b2 * inv_a0;
        self.a1 = a1 * inv_a0;
        self.a2 = a2 * inv_a0;
    }
}
