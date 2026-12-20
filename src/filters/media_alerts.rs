//! OBS Studio filter spec for `Media & Alerts` (`obs_media_alerts_filter`).

use std::ffi::CStr;

use crate::dsp::media_alerts::{MediaAlertsParams, MediaAlertsProcessor, MediaPolish};
use crate::filters::AudioFilterSpec;
use crate::obs_ffi::{
    ObsApi, ObsData, ObsProperties, ObsSourceInfo, OBS_COMBO_FORMAT_INT, OBS_COMBO_TYPE_LIST,
};

const KEY_TARGET_LEVEL: &CStr = c"target_level";
const KEY_SOUND_POLISH: &CStr = c"sound_polish";
const KEY_AUTO_LEVEL: &CStr = c"auto_level";

const DEFAULT_TARGET_LEVEL_DB: f64 = -10.0; // Matches Voice Chat tier (-5 dB below mic)
const DEFAULT_SOUND_POLISH: i64 = 0; // Transparent
const DEFAULT_AUTO_LEVEL: bool = true;

struct MediaAlertsSpec;

impl AudioFilterSpec for MediaAlertsSpec {
    type Params = MediaAlertsParams;
    type Processor = MediaAlertsProcessor;

    const ID: &'static CStr = c"obs_media_alerts_filter";
    const NAME: &'static CStr = c"Media & Alerts";
    const LOG_NAME: &'static str = "Media & Alerts";

    fn pack(params: Self::Params) -> u64 {
        let target_bits = params.target_level_db.clamp(-30.0, -1.0).to_bits() as u64;
        target_bits | ((params.polish as u64) << 32) | ((params.auto_level as u64) << 34)
    }

    fn unpack(packed: u64) -> Self::Params {
        let target_db = f32::from_bits(packed as u32);
        MediaAlertsParams {
            target_level_db: if target_db.is_finite() {
                target_db.clamp(-30.0, -1.0)
            } else {
                DEFAULT_TARGET_LEVEL_DB as f32
            },
            polish: MediaPolish::from_u32(((packed >> 32) & 3) as u32),
            auto_level: (packed >> 34) & 1 != 0,
        }
    }

    unsafe fn read_settings(api: &ObsApi, settings: *mut ObsData) -> Self::Params {
        if settings.is_null() {
            return MediaAlertsParams::default();
        }
        let target_db = (api.obs_data_get_double)(settings, KEY_TARGET_LEVEL.as_ptr()) as f32;
        let polish_raw =
            (api.obs_data_get_int)(settings, KEY_SOUND_POLISH.as_ptr()).clamp(0, 2) as u32;
        let auto_level = (api.obs_data_get_bool)(settings, KEY_AUTO_LEVEL.as_ptr());

        MediaAlertsParams {
            target_level_db: if target_db.is_finite() {
                target_db.clamp(-30.0, -1.0)
            } else {
                DEFAULT_TARGET_LEVEL_DB as f32
            },
            polish: MediaPolish::from_u32(polish_raw),
            auto_level,
        }
    }

    unsafe fn set_defaults(api: &ObsApi, settings: *mut ObsData) {
        (api.obs_data_set_default_double)(
            settings,
            KEY_TARGET_LEVEL.as_ptr(),
            DEFAULT_TARGET_LEVEL_DB,
        );
        (api.obs_data_set_default_int)(settings, KEY_SOUND_POLISH.as_ptr(), DEFAULT_SOUND_POLISH);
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
                c"Maximum ceiling on OBS's meter for alerts, TTS, widgets, and video clips (default -10.0 dB, sitting 5 dB below your -5.0 dB mic)."
                    .as_ptr(),
            );
        }

        let p_polish = (api.obs_properties_add_list)(
            props,
            KEY_SOUND_POLISH.as_ptr(),
            c"Sound Polish".as_ptr(),
            OBS_COMBO_TYPE_LIST,
            OBS_COMBO_FORMAT_INT,
        );
        if !p_polish.is_null() {
            (api.obs_property_list_add_int)(p_polish, c"Transparent (Default)".as_ptr(), 0);
            (api.obs_property_list_add_int)(p_polish, c"Smooth (Tame Harsh Clips)".as_ptr(), 1);
            (api.obs_property_list_add_int)(p_polish, c"Voice Focus (Videos / TTS)".as_ptr(), 2);
            (api.obs_property_set_long_description)(
                p_polish,
                c"Transparent cuts only sub-30 Hz DC/meme rumble, Smooth softens screechy alerts, Voice Focus clears mud for videos and TTS."
                    .as_ptr(),
            );
        }

        let p_auto = (api.obs_properties_add_bool)(
            props,
            KEY_AUTO_LEVEL.as_ptr(),
            c"Auto-Level Clips".as_ptr(),
        );
        if !p_auto.is_null() {
            (api.obs_property_set_long_description)(
                p_auto,
                c"Short-burst K-weighted auto-leveler (-18 to +10 dB) plus fast anti-blast RMS compression evens out loud and quiet alerts without boosting silence."
                    .as_ptr(),
            );
        }
    }

    fn create_processor(
        sample_rate: u32,
        channels: usize,
        initial: Self::Params,
    ) -> Self::Processor {
        MediaAlertsProcessor::with_params(sample_rate, channels, initial)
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
    super::build_source_info::<MediaAlertsSpec>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_media_params_round_trip_all_fields() {
        for expected in [
            MediaAlertsParams::default(),
            MediaAlertsParams {
                target_level_db: -30.0,
                polish: MediaPolish::Smooth,
                auto_level: false,
            },
            MediaAlertsParams {
                target_level_db: -1.0,
                polish: MediaPolish::VoiceFocus,
                auto_level: true,
            },
        ] {
            let actual = MediaAlertsSpec::unpack(MediaAlertsSpec::pack(expected));
            assert!((actual.target_level_db - expected.target_level_db).abs() < 1.0e-5);
            assert_eq!(actual.polish, expected.polish);
            assert_eq!(actual.auto_level, expected.auto_level);
        }
    }
}
