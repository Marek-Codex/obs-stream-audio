//! OBS Studio filter spec for `Vocal Clarity` (`obs_vocal_clarity_filter`).

use std::ffi::CStr;

use crate::dsp::denoiser::NoiseSuppressionMode;
use crate::dsp::vocal_clarity::{VocalClarityParams, VocalClarityProcessor, VoiceTone};
use crate::filters::AudioFilterSpec;
use crate::obs_ffi::{
    ObsApi, ObsData, ObsProperties, ObsSourceInfo, OBS_COMBO_FORMAT_INT, OBS_COMBO_TYPE_LIST,
};

const KEY_CLARITY: &CStr = c"clarity";
const KEY_VOICE_TONE: &CStr = c"voice_tone";
const KEY_NOISE: &CStr = c"noise_suppression";
const KEY_AUTO_LEVEL: &CStr = c"auto_level";
const KEY_OUTPUT_GAIN: &CStr = c"output_gain";
const KEY_MAX_LEVEL: &CStr = c"max_level";

const DEFAULT_CLARITY_PCT: i64 = 55;
const DEFAULT_VOICE_TONE: i64 = 0; // Natural
const DEFAULT_NOISE_MODE: i64 = 2; // Balanced
const DEFAULT_AUTO_LEVEL: bool = true;
const DEFAULT_OUTPUT_GAIN_DB: f64 = 0.0;
const DEFAULT_MAX_LEVEL_DB: f64 = -5.0;

struct VocalClaritySpec;

impl AudioFilterSpec for VocalClaritySpec {
    type Params = VocalClarityParams;
    type Processor = VocalClarityProcessor;

    const ID: &'static CStr = c"obs_vocal_clarity_filter";
    const NAME: &'static CStr = c"Vocal Clarity";
    const LOG_NAME: &'static str = "Vocal Clarity";

    fn pack(params: Self::Params) -> u64 {
        let gain_c = (params.output_gain_db.clamp(-12.0, 12.0) * 100.0).round() as i16 as u16;
        let max_c = (params.max_level_db.clamp(-24.0, -0.5) * 100.0).round() as i16 as u16;
        let clarity = (params.clarity.clamp(0.0, 1.0) * 100.0).round() as u64;
        (gain_c as u64)
            | ((max_c as u64) << 16)
            | (clarity << 32)
            | ((params.noise_mode as u64) << 39)
            | ((params.auto_level as u64) << 41)
            | ((params.voice_tone as u64) << 42)
    }

    fn unpack(packed: u64) -> Self::Params {
        let gain_c = (packed & 0xffff) as u16 as i16;
        let max_c = ((packed >> 16) & 0xffff) as u16 as i16;
        VocalClarityParams {
            output_gain_db: (gain_c as f32 * 0.01).clamp(-12.0, 12.0),
            max_level_db: (max_c as f32 * 0.01).clamp(-24.0, -0.5),
            clarity: ((packed >> 32) & 0x7f).min(100) as f32 * 0.01,
            noise_mode: NoiseSuppressionMode::from_u32(((packed >> 39) & 3) as u32),
            auto_level: (packed >> 41) & 1 != 0,
            voice_tone: VoiceTone::from_u32(((packed >> 42) & 3) as u32),
        }
    }

    unsafe fn read_settings(api: &ObsApi, settings: *mut ObsData) -> Self::Params {
        if settings.is_null() {
            return VocalClarityParams::default();
        }
        let clarity_pct = (api.obs_data_get_int)(settings, KEY_CLARITY.as_ptr()).clamp(0, 100);
        let tone_raw = (api.obs_data_get_int)(settings, KEY_VOICE_TONE.as_ptr()).clamp(0, 3) as u32;
        let noise_raw = (api.obs_data_get_int)(settings, KEY_NOISE.as_ptr()).clamp(0, 3) as u32;
        let auto_level = (api.obs_data_get_bool)(settings, KEY_AUTO_LEVEL.as_ptr());
        let output_gain_db = (api.obs_data_get_double)(settings, KEY_OUTPUT_GAIN.as_ptr()) as f32;
        let max_level_db = (api.obs_data_get_double)(settings, KEY_MAX_LEVEL.as_ptr()) as f32;

        VocalClarityParams {
            clarity: clarity_pct as f32 * 0.01,
            voice_tone: VoiceTone::from_u32(tone_raw),
            noise_mode: NoiseSuppressionMode::from_u32(noise_raw),
            auto_level,
            output_gain_db: if output_gain_db.is_finite() {
                output_gain_db.clamp(-12.0, 12.0)
            } else {
                DEFAULT_OUTPUT_GAIN_DB as f32
            },
            max_level_db: if max_level_db.is_finite() {
                max_level_db.clamp(-24.0, -0.5)
            } else {
                DEFAULT_MAX_LEVEL_DB as f32
            },
        }
    }

    unsafe fn set_defaults(api: &ObsApi, settings: *mut ObsData) {
        (api.obs_data_set_default_int)(settings, KEY_CLARITY.as_ptr(), DEFAULT_CLARITY_PCT);
        (api.obs_data_set_default_int)(settings, KEY_VOICE_TONE.as_ptr(), DEFAULT_VOICE_TONE);
        (api.obs_data_set_default_int)(settings, KEY_NOISE.as_ptr(), DEFAULT_NOISE_MODE);
        (api.obs_data_set_default_bool)(settings, KEY_AUTO_LEVEL.as_ptr(), DEFAULT_AUTO_LEVEL);
        (api.obs_data_set_default_double)(
            settings,
            KEY_OUTPUT_GAIN.as_ptr(),
            DEFAULT_OUTPUT_GAIN_DB,
        );
        (api.obs_data_set_default_double)(settings, KEY_MAX_LEVEL.as_ptr(), DEFAULT_MAX_LEVEL_DB);
    }

    unsafe fn build_properties(api: &ObsApi, props: *mut ObsProperties) {
        let p_clarity = (api.obs_properties_add_int_slider)(
            props,
            KEY_CLARITY.as_ptr(),
            c"Clarity".as_ptr(),
            0,
            100,
            1,
        );
        if !p_clarity.is_null() {
            (api.obs_property_int_set_suffix)(p_clarity, c"%".as_ptr());
            (api.obs_property_set_long_description)(
                p_clarity,
                c"Scales the clean pre-denoiser high-pass filter and selected Voice Tone EQ curve. Zero dynamic chatter."
                    .as_ptr(),
            );
        }

        let p_tone = (api.obs_properties_add_list)(
            props,
            KEY_VOICE_TONE.as_ptr(),
            c"Voice Tone".as_ptr(),
            OBS_COMBO_TYPE_LIST,
            OBS_COMBO_FORMAT_INT,
        );
        if !p_tone.is_null() {
            (api.obs_property_list_add_int)(p_tone, c"Natural (Default)".as_ptr(), 0);
            (api.obs_property_list_add_int)(p_tone, c"Broadcast (Warm)".as_ptr(), 1);
            (api.obs_property_list_add_int)(p_tone, c"Crisp (Cut Through)".as_ptr(), 2);
            (api.obs_property_list_add_int)(p_tone, c"Smooth (De-Harsh)".as_ptr(), 3);
            (api.obs_property_set_long_description)(
                p_tone,
                c"Static studio EQ voicing: Natural fits most voices/mics, Broadcast adds warm low body, Crisp lifts dark mics, Smooth tames bright/sibilant mics."
                    .as_ptr(),
            );
        }

        let p_noise = (api.obs_properties_add_list)(
            props,
            KEY_NOISE.as_ptr(),
            c"Noise Suppression".as_ptr(),
            OBS_COMBO_TYPE_LIST,
            OBS_COMBO_FORMAT_INT,
        );
        if !p_noise.is_null() {
            (api.obs_property_list_add_int)(p_noise, c"Off".as_ptr(), 0);
            (api.obs_property_list_add_int)(p_noise, c"Light".as_ptr(), 1);
            (api.obs_property_list_add_int)(p_noise, c"Balanced".as_ptr(), 2);
            (api.obs_property_list_add_int)(p_noise, c"Strong".as_ptr(), 3);
            (api.obs_property_set_long_description)(
                p_noise,
                c"Continuous full-band 48 kHz DeepFilterNet3 (no stage-switching artifacts). Light = 12 dB cap, Balanced = 20 dB cap, Strong = 35 dB cap, Off = zero denoiser latency."
                    .as_ptr(),
            );
        }

        let p_auto =
            (api.obs_properties_add_bool)(props, KEY_AUTO_LEVEL.as_ptr(), c"Auto-Level".as_ptr());
        if !p_auto.is_null() {
            (api.obs_property_set_long_description)(
                p_auto,
                c"K-weighted leveling toward -16 LUFS (1.8 s conversational hold, 6 s slow silence release) with smooth 15 ms RMS compression."
                    .as_ptr(),
            );
        }

        let p_gain = (api.obs_properties_add_float_slider)(
            props,
            KEY_OUTPUT_GAIN.as_ptr(),
            c"Output Gain".as_ptr(),
            -12.0,
            12.0,
            0.5,
        );
        if !p_gain.is_null() {
            (api.obs_property_float_set_suffix)(p_gain, c" dB".as_ptr());
            (api.obs_property_set_long_description)(
                p_gain,
                c"Final output trim applied before the Max Level limiter.".as_ptr(),
            );
        }

        let p_max = (api.obs_properties_add_float_slider)(
            props,
            KEY_MAX_LEVEL.as_ptr(),
            c"Max Level".as_ptr(),
            -24.0,
            -0.5,
            0.5,
        );
        if !p_max.is_null() {
            (api.obs_property_float_set_suffix)(p_max, c" dB".as_ptr());
            (api.obs_property_set_long_description)(
                p_max,
                c"Safety limiter ceiling on OBS's audio meter (default -5.0 dB). Replaces a separate stock Limiter filter."
                    .as_ptr(),
            );
        }
    }

    fn create_processor(
        sample_rate: u32,
        channels: usize,
        initial: Self::Params,
    ) -> Self::Processor {
        VocalClarityProcessor::with_params(sample_rate, channels, initial)
    }

    fn process_audio(
        processor: &mut Self::Processor,
        sample_rate: u32,
        channels: &mut [&mut [f32]],
        params: Self::Params,
    ) -> u64 {
        processor.process(sample_rate, channels, params)
    }
}

pub fn build_source_info() -> ObsSourceInfo {
    super::build_source_info::<VocalClaritySpec>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_vocal_params_round_trip_all_fields() {
        let cases = [
            VocalClarityParams::default(),
            VocalClarityParams {
                clarity: 0.0,
                voice_tone: VoiceTone::Natural,
                noise_mode: NoiseSuppressionMode::Off,
                auto_level: false,
                output_gain_db: -12.0,
                max_level_db: -24.0,
            },
            VocalClarityParams {
                clarity: 1.0,
                voice_tone: VoiceTone::Smooth,
                noise_mode: NoiseSuppressionMode::Strong,
                auto_level: true,
                output_gain_db: 12.0,
                max_level_db: -0.5,
            },
            VocalClarityParams {
                clarity: 0.73,
                voice_tone: VoiceTone::Broadcast,
                noise_mode: NoiseSuppressionMode::Light,
                auto_level: false,
                output_gain_db: -3.5,
                max_level_db: -6.5,
            },
        ];

        for expected in cases {
            let actual = VocalClaritySpec::unpack(VocalClaritySpec::pack(expected));
            assert!((actual.clarity - expected.clarity).abs() < 0.005);
            assert_eq!(actual.voice_tone, expected.voice_tone);
            assert_eq!(actual.noise_mode, expected.noise_mode);
            assert_eq!(actual.auto_level, expected.auto_level);
            assert!((actual.output_gain_db - expected.output_gain_db).abs() < 0.015);
            assert!((actual.max_level_db - expected.max_level_db).abs() < 0.015);
        }
    }
}
