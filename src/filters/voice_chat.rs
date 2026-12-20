//! OBS Studio filter spec for `Voice Chat` (`obs_voice_chat_filter`).

use std::ffi::CStr;

use crate::dsp::voice_chat::{ChatTone, VoiceChatParams, VoiceChatProcessor};
use crate::filters::AudioFilterSpec;
use crate::obs_ffi::{
    ObsApi, ObsData, ObsProperties, ObsSourceInfo, OBS_COMBO_FORMAT_INT, OBS_COMBO_TYPE_LIST,
};

const KEY_TARGET_LEVEL: &CStr = c"target_level";
const KEY_CLEANUP: &CStr = c"cleanup";
const KEY_CHAT_TONE: &CStr = c"chat_tone";
const KEY_AUTO_LEVEL: &CStr = c"auto_level";

const DEFAULT_TARGET_LEVEL_DB: f64 = -10.0; // -5 dB below default -5.0 dB mic ceiling
const DEFAULT_CLEANUP_PCT: i64 = 50;
const DEFAULT_CHAT_TONE: i64 = 0; // Balanced
const DEFAULT_AUTO_LEVEL: bool = true;

struct VoiceChatSpec;

impl AudioFilterSpec for VoiceChatSpec {
    type Params = VoiceChatParams;
    type Processor = VoiceChatProcessor;

    const ID: &'static CStr = c"obs_voice_chat_filter";
    const NAME: &'static CStr = c"Voice Chat";
    const LOG_NAME: &'static str = "Voice Chat";

    fn pack(params: Self::Params) -> u64 {
        let target_bits = params.target_level_db.clamp(-30.0, -1.0).to_bits() as u64;
        let cleanup_pct = (params.cleanup.clamp(0.0, 1.0) * 100.0).round() as u64;
        target_bits
            | (cleanup_pct << 32)
            | ((params.tone as u64) << 39)
            | ((params.auto_level as u64) << 41)
    }

    fn unpack(packed: u64) -> Self::Params {
        let target_db = f32::from_bits(packed as u32);
        VoiceChatParams {
            target_level_db: if target_db.is_finite() {
                target_db.clamp(-30.0, -1.0)
            } else {
                DEFAULT_TARGET_LEVEL_DB as f32
            },
            cleanup: ((packed >> 32) & 0x7f).min(100) as f32 * 0.01,
            tone: ChatTone::from_u32(((packed >> 39) & 3) as u32),
            auto_level: (packed >> 41) & 1 != 0,
        }
    }

    unsafe fn read_settings(api: &ObsApi, settings: *mut ObsData) -> Self::Params {
        if settings.is_null() {
            return VoiceChatParams::default();
        }
        let target_db = (api.obs_data_get_double)(settings, KEY_TARGET_LEVEL.as_ptr()) as f32;
        let cleanup_pct = (api.obs_data_get_int)(settings, KEY_CLEANUP.as_ptr()).clamp(0, 100);
        let tone_raw = (api.obs_data_get_int)(settings, KEY_CHAT_TONE.as_ptr()).clamp(0, 2) as u32;
        let auto_level = (api.obs_data_get_bool)(settings, KEY_AUTO_LEVEL.as_ptr());

        VoiceChatParams {
            target_level_db: if target_db.is_finite() {
                target_db.clamp(-30.0, -1.0)
            } else {
                DEFAULT_TARGET_LEVEL_DB as f32
            },
            cleanup: cleanup_pct as f32 * 0.01,
            tone: ChatTone::from_u32(tone_raw),
            auto_level,
        }
    }

    unsafe fn set_defaults(api: &ObsApi, settings: *mut ObsData) {
        (api.obs_data_set_default_double)(
            settings,
            KEY_TARGET_LEVEL.as_ptr(),
            DEFAULT_TARGET_LEVEL_DB,
        );
        (api.obs_data_set_default_int)(settings, KEY_CLEANUP.as_ptr(), DEFAULT_CLEANUP_PCT);
        (api.obs_data_set_default_int)(settings, KEY_CHAT_TONE.as_ptr(), DEFAULT_CHAT_TONE);
        (api.obs_data_set_default_bool)(settings, KEY_AUTO_LEVEL.as_ptr(), DEFAULT_AUTO_LEVEL);
    }

    unsafe fn build_properties(api: &ObsApi, props: *mut ObsProperties) {
        let p_target = (api.obs_properties_add_float_slider)(
            props,
            KEY_TARGET_LEVEL.as_ptr(),
            c"Target Level".as_ptr(),
            -30.0,
            -1.0,
            0.5,
        );
        if !p_target.is_null() {
            (api.obs_property_float_set_suffix)(p_target, c" dB".as_ptr());
            (api.obs_property_set_long_description)(
                p_target,
                c"Maximum voice chat ceiling on OBS's meter (default -10.0 dB, sitting 5 dB below your -5.0 dB mic ceiling)."
                    .as_ptr(),
            );
        }

        let p_cleanup = (api.obs_properties_add_int_slider)(
            props,
            KEY_CLEANUP.as_ptr(),
            c"Voice Cleanup".as_ptr(),
            0,
            100,
            1,
        );
        if !p_cleanup.is_null() {
            (api.obs_property_int_set_suffix)(p_cleanup, c"%".as_ptr());
            (api.obs_property_set_long_description)(
                p_cleanup,
                c"Applies gentle static EQ for Discord/party headsets (zero double-denoising on top of Krisp or Opus)."
                    .as_ptr(),
            );
        }

        let p_tone = (api.obs_properties_add_list)(
            props,
            KEY_CHAT_TONE.as_ptr(),
            c"Chat Tone".as_ptr(),
            OBS_COMBO_TYPE_LIST,
            OBS_COMBO_FORMAT_INT,
        );
        if !p_tone.is_null() {
            (api.obs_property_list_add_int)(p_tone, c"Balanced (Default)".as_ptr(), 0);
            (api.obs_property_list_add_int)(p_tone, c"Smooth (Tame Harsh Mics)".as_ptr(), 1);
            (api.obs_property_list_add_int)(p_tone, c"Clear (Lift Muffled Mics)".as_ptr(), 2);
            (api.obs_property_set_long_description)(
                p_tone,
                c"Balanced fits mixed headsets, Smooth softens piercing mics, and Clear brings up muffled/distant voices."
                    .as_ptr(),
            );
        }

        let p_auto = (api.obs_properties_add_bool)(
            props,
            KEY_AUTO_LEVEL.as_ptr(),
            c"Auto-Level Speakers".as_ptr(),
        );
        if !p_auto.is_null() {
            (api.obs_property_set_long_description)(
                p_auto,
                c"Fast-adapting multi-speaker K-weighted leveler plus smooth RMS anti-scream compression so quiet and loud friends match cleanly."
                    .as_ptr(),
            );
        }
    }

    fn create_processor(
        sample_rate: u32,
        channels: usize,
        initial: Self::Params,
    ) -> Self::Processor {
        VoiceChatProcessor::with_params(sample_rate, channels, initial)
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
    super::build_source_info::<VoiceChatSpec>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_voice_chat_params_round_trip_all_fields() {
        for expected in [
            VoiceChatParams::default(),
            VoiceChatParams {
                target_level_db: -30.0,
                cleanup: 0.0,
                tone: ChatTone::Smooth,
                auto_level: false,
            },
            VoiceChatParams {
                target_level_db: -1.0,
                cleanup: 1.0,
                tone: ChatTone::Clear,
                auto_level: true,
            },
        ] {
            let actual = VoiceChatSpec::unpack(VoiceChatSpec::pack(expected));
            assert!((actual.target_level_db - expected.target_level_db).abs() < 1.0e-5);
            assert!((actual.cleanup - expected.cleanup).abs() < 0.005);
            assert_eq!(actual.tone, expected.tone);
            assert_eq!(actual.auto_level, expected.auto_level);
        }
    }
}
