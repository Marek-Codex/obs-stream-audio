//! OBS Studio filter spec for `Music Bed` (`obs_music_bed_filter`).

use std::ffi::CStr;

use crate::dsp::music_bed::{MusicBedParams, MusicBedProcessor, MusicStyle};
use crate::filters::AudioFilterSpec;
use crate::obs_ffi::{
    ObsApi, ObsData, ObsProperties, ObsSourceInfo, OBS_COMBO_FORMAT_INT, OBS_COMBO_TYPE_LIST,
};

const KEY_TARGET_LEVEL: &CStr = c"target_level";
const KEY_VOCAL_SPACE: &CStr = c"vocal_space";
const KEY_MUSIC_STYLE: &CStr = c"music_style";
const KEY_AUTO_LEVEL: &CStr = c"auto_level";

const DEFAULT_TARGET_LEVEL_DB: f64 = -25.0;
const DEFAULT_VOCAL_SPACE_PCT: i64 = 60;
const DEFAULT_MUSIC_STYLE: i64 = 0; // Natural
const DEFAULT_AUTO_LEVEL: bool = true;

struct MusicBedSpec;

impl AudioFilterSpec for MusicBedSpec {
    type Params = MusicBedParams;
    type Processor = MusicBedProcessor;

    const ID: &'static CStr = c"obs_music_bed_filter";
    const NAME: &'static CStr = c"Music Bed";
    const LOG_NAME: &'static str = "Music Bed";

    fn pack(params: Self::Params) -> u64 {
        let target_bits = params.target_level_db.clamp(-45.0, -6.0).to_bits() as u64;
        let space_pct = (params.vocal_space.clamp(0.0, 1.0) * 100.0).round() as u64;
        target_bits
            | (space_pct << 32)
            | ((params.style as u64) << 39)
            | ((params.auto_level as u64) << 41)
    }

    fn unpack(packed: u64) -> Self::Params {
        let target_db = f32::from_bits(packed as u32);
        MusicBedParams {
            target_level_db: if target_db.is_finite() {
                target_db.clamp(-45.0, -6.0)
            } else {
                DEFAULT_TARGET_LEVEL_DB as f32
            },
            vocal_space: ((packed >> 32) & 0x7f).min(100) as f32 * 0.01,
            style: MusicStyle::from_u32(((packed >> 39) & 3) as u32),
            auto_level: (packed >> 41) & 1 != 0,
        }
    }

    unsafe fn read_settings(api: &ObsApi, settings: *mut ObsData) -> Self::Params {
        if settings.is_null() {
            return MusicBedParams::default();
        }
        let target_db = (api.obs_data_get_double)(settings, KEY_TARGET_LEVEL.as_ptr()) as f32;
        let space_pct = (api.obs_data_get_int)(settings, KEY_VOCAL_SPACE.as_ptr()).clamp(0, 100);
        let style_raw =
            (api.obs_data_get_int)(settings, KEY_MUSIC_STYLE.as_ptr()).clamp(0, 2) as u32;
        let auto_level = (api.obs_data_get_bool)(settings, KEY_AUTO_LEVEL.as_ptr());

        MusicBedParams {
            target_level_db: if target_db.is_finite() {
                target_db.clamp(-45.0, -6.0)
            } else {
                DEFAULT_TARGET_LEVEL_DB as f32
            },
            vocal_space: space_pct as f32 * 0.01,
            style: MusicStyle::from_u32(style_raw),
            auto_level,
        }
    }

    unsafe fn set_defaults(api: &ObsApi, settings: *mut ObsData) {
        (api.obs_data_set_default_double)(
            settings,
            KEY_TARGET_LEVEL.as_ptr(),
            DEFAULT_TARGET_LEVEL_DB,
        );
        (api.obs_data_set_default_int)(settings, KEY_VOCAL_SPACE.as_ptr(), DEFAULT_VOCAL_SPACE_PCT);
        (api.obs_data_set_default_int)(settings, KEY_MUSIC_STYLE.as_ptr(), DEFAULT_MUSIC_STYLE);
        (api.obs_data_set_default_bool)(settings, KEY_AUTO_LEVEL.as_ptr(), DEFAULT_AUTO_LEVEL);
    }

    unsafe fn build_properties(api: &ObsApi, props: *mut ObsProperties) {
        let p_target = (api.obs_properties_add_float_slider)(
            props,
            KEY_TARGET_LEVEL.as_ptr(),
            c"Target Level".as_ptr(),
            -45.0,
            -6.0,
            0.5,
        );
        if !p_target.is_null() {
            (api.obs_property_float_set_suffix)(p_target, c" dB".as_ptr());
            (api.obs_property_set_long_description)(
                p_target,
                c"Sets the maximum background level on OBS's audio meter (like a Limiter threshold, e.g. -25 dB). Quiet songs rise smoothly and loud songs stay cleanly under this ceiling."
                    .as_ptr(),
            );
        }

        let p_space = (api.obs_properties_add_int_slider)(
            props,
            KEY_VOCAL_SPACE.as_ptr(),
            c"Vocal Space".as_ptr(),
            0,
            100,
            1,
        );
        if !p_space.is_null() {
            (api.obs_property_int_set_suffix)(p_space, c"%".as_ptr());
            (api.obs_property_set_long_description)(
                p_space,
                c"Clears room in the center for your voice while keeping stereo instruments wide and rolling off muddy sub-bass and harsh treble."
                    .as_ptr(),
            );
        }

        let p_style = (api.obs_properties_add_list)(
            props,
            KEY_MUSIC_STYLE.as_ptr(),
            c"Music Style".as_ptr(),
            OBS_COMBO_TYPE_LIST,
            OBS_COMBO_FORMAT_INT,
        );
        if !p_style.is_null() {
            (api.obs_property_list_add_int)(p_style, c"Natural (Default)".as_ptr(), 0);
            (api.obs_property_list_add_int)(p_style, c"Warm (Chill / Lo-Fi)".as_ptr(), 1);
            (api.obs_property_list_add_int)(p_style, c"Wide (Vocal Music)".as_ptr(), 2);
            (api.obs_property_set_long_description)(
                p_style,
                c"Natural works on any genre, Warm softens treble for chill streams, and Wide carves extra center space for songs with singers."
                    .as_ptr(),
            );
        }

        let p_auto = (api.obs_properties_add_bool)(
            props,
            KEY_AUTO_LEVEL.as_ptr(),
            c"Auto-Level Songs".as_ptr(),
        );
        if !p_auto.is_null() {
            (api.obs_property_set_long_description)(
                p_auto,
                c"Smoothly evens out quiet and loud tracks before the ceiling limiter so drums stay punchy instead of getting squashed."
                    .as_ptr(),
            );
        }
    }

    fn create_processor(
        sample_rate: u32,
        channels: usize,
        initial: Self::Params,
    ) -> Self::Processor {
        MusicBedProcessor::with_params(sample_rate, channels, initial)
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
    super::build_source_info::<MusicBedSpec>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_music_params_round_trip_all_fields() {
        for expected in [
            MusicBedParams::default(),
            MusicBedParams {
                target_level_db: -45.0,
                vocal_space: 0.0,
                style: MusicStyle::Warm,
                auto_level: false,
            },
            MusicBedParams {
                target_level_db: -6.0,
                vocal_space: 1.0,
                style: MusicStyle::Wide,
                auto_level: true,
            },
        ] {
            let actual = MusicBedSpec::unpack(MusicBedSpec::pack(expected));
            assert!((actual.target_level_db - expected.target_level_db).abs() < 1.0e-5);
            assert!((actual.vocal_space - expected.vocal_space).abs() < 0.005);
            assert_eq!(actual.style, expected.style);
            assert_eq!(actual.auto_level, expected.auto_level);
        }
    }
}
