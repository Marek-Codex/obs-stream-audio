//! OBS Studio filter spec for `Game Audio` (`obs_game_audio_filter`).

use std::ffi::CStr;

use crate::dsp::game_audio::{GameAudioParams, GameAudioProcessor, GameProfile};
use crate::filters::AudioFilterSpec;
use crate::obs_ffi::{
    ObsApi, ObsData, ObsProperties, ObsSourceInfo, OBS_COMBO_FORMAT_INT, OBS_COMBO_TYPE_LIST,
};

const KEY_MAX_LEVEL: &CStr = c"max_level";
const KEY_QUIET_BOOST: &CStr = c"quiet_boost";
const KEY_SOUND_PROFILE: &CStr = c"sound_profile";
const KEY_SMOOTH_PEAKS: &CStr = c"smooth_loud_peaks";

const DEFAULT_MAX_LEVEL_DB: f64 = -15.0; // Matches user's OBS Limiter threshold
const DEFAULT_QUIET_BOOST_PCT: i64 = 50;
const DEFAULT_SOUND_PROFILE: i64 = 0; // Transparent
const DEFAULT_SMOOTH_PEAKS: bool = true;

struct GameAudioSpec;

impl AudioFilterSpec for GameAudioSpec {
    type Params = GameAudioParams;
    type Processor = GameAudioProcessor;

    const ID: &'static CStr = c"obs_game_audio_filter";
    const NAME: &'static CStr = c"Game Audio";
    const LOG_NAME: &'static str = "Game Audio";

    fn pack(params: Self::Params) -> u64 {
        let max_bits = params.max_level_db.clamp(-36.0, -0.5).to_bits() as u64;
        let boost_pct = (params.quiet_boost.clamp(0.0, 1.0) * 100.0).round() as u64;
        max_bits
            | (boost_pct << 32)
            | ((params.profile as u64) << 39)
            | ((params.smooth_loud_peaks as u64) << 41)
    }

    fn unpack(packed: u64) -> Self::Params {
        let max_db = f32::from_bits(packed as u32);
        GameAudioParams {
            max_level_db: if max_db.is_finite() {
                max_db.clamp(-36.0, -0.5)
            } else {
                DEFAULT_MAX_LEVEL_DB as f32
            },
            quiet_boost: ((packed >> 32) & 0x7f).min(100) as f32 * 0.01,
            profile: GameProfile::from_u32(((packed >> 39) & 3) as u32),
            smooth_loud_peaks: (packed >> 41) & 1 != 0,
        }
    }

    unsafe fn read_settings(api: &ObsApi, settings: *mut ObsData) -> Self::Params {
        if settings.is_null() {
            return GameAudioParams::default();
        }
        let max_db = (api.obs_data_get_double)(settings, KEY_MAX_LEVEL.as_ptr()) as f32;
        let boost_pct = (api.obs_data_get_int)(settings, KEY_QUIET_BOOST.as_ptr()).clamp(0, 100);
        let profile_raw =
            (api.obs_data_get_int)(settings, KEY_SOUND_PROFILE.as_ptr()).clamp(0, 2) as u32;
        let smooth_peaks = (api.obs_data_get_bool)(settings, KEY_SMOOTH_PEAKS.as_ptr());

        GameAudioParams {
            max_level_db: if max_db.is_finite() {
                max_db.clamp(-36.0, -0.5)
            } else {
                DEFAULT_MAX_LEVEL_DB as f32
            },
            quiet_boost: boost_pct as f32 * 0.01,
            profile: GameProfile::from_u32(profile_raw),
            smooth_loud_peaks: smooth_peaks,
        }
    }

    unsafe fn set_defaults(api: &ObsApi, settings: *mut ObsData) {
        (api.obs_data_set_default_double)(settings, KEY_MAX_LEVEL.as_ptr(), DEFAULT_MAX_LEVEL_DB);
        (api.obs_data_set_default_int)(settings, KEY_QUIET_BOOST.as_ptr(), DEFAULT_QUIET_BOOST_PCT);
        (api.obs_data_set_default_int)(settings, KEY_SOUND_PROFILE.as_ptr(), DEFAULT_SOUND_PROFILE);
        (api.obs_data_set_default_bool)(settings, KEY_SMOOTH_PEAKS.as_ptr(), DEFAULT_SMOOTH_PEAKS);
    }

    unsafe fn build_properties(api: &ObsApi, props: *mut ObsProperties) {
        let p_max = (api.obs_properties_add_float_slider)(
            props,
            KEY_MAX_LEVEL.as_ptr(),
            c"Max Level".as_ptr(),
            -36.0,
            -0.5,
            0.5,
        );
        if !p_max.is_null() {
            (api.obs_property_float_set_suffix)(p_max, c" dB".as_ptr());
            (api.obs_property_set_long_description)(
                p_max,
                c"Maximum game audio ceiling on OBS's meter (default -15 dB). Fast-recovery 3 ms lookahead limiter keeps gunshots capped without ducking footsteps."
                    .as_ptr(),
            );
        }

        let p_boost = (api.obs_properties_add_int_slider)(
            props,
            KEY_QUIET_BOOST.as_ptr(),
            c"Quiet Boost".as_ptr(),
            0,
            100,
            1,
        );
        if !p_boost.is_null() {
            (api.obs_property_int_set_suffix)(p_boost, c"%".as_ptr());
            (api.obs_property_set_long_description)(
                p_boost,
                c"Stereo-linked, noise-floor-gated upward compression: lifts quiet footsteps while keeping menu silence quiet and preserving L/R direction and distance."
                    .as_ptr(),
            );
        }

        let p_profile = (api.obs_properties_add_list)(
            props,
            KEY_SOUND_PROFILE.as_ptr(),
            c"Sound Profile".as_ptr(),
            OBS_COMBO_TYPE_LIST,
            OBS_COMBO_FORMAT_INT,
        );
        if !p_profile.is_null() {
            (api.obs_property_list_add_int)(p_profile, c"Transparent (Default)".as_ptr(), 0);
            (api.obs_property_list_add_int)(p_profile, c"Footsteps (FPS Clarity)".as_ptr(), 1);
            (api.obs_property_list_add_int)(p_profile, c"Cinematic (Warm)".as_ptr(), 2);
            (api.obs_property_set_long_description)(
                p_profile,
                c"Transparent leaves EQ untouched, Footsteps trims explosion mud and lifts 2.8 kHz cues, Cinematic softens harsh gunfire highs."
                    .as_ptr(),
            );
        }

        let p_smooth = (api.obs_properties_add_bool)(
            props,
            KEY_SMOOTH_PEAKS.as_ptr(),
            c"Smooth Loud Peaks".as_ptr(),
        );
        if !p_smooth.is_null() {
            (api.obs_property_set_long_description)(
                p_smooth,
                c"Gently compresses loud explosions and gunfire before the Max Level limiter so the game stays natural instead of brickwall ducking."
                    .as_ptr(),
            );
        }
    }

    fn create_processor(
        sample_rate: u32,
        channels: usize,
        initial: Self::Params,
    ) -> Self::Processor {
        GameAudioProcessor::with_params(sample_rate, channels, initial)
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
    super::build_source_info::<GameAudioSpec>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_game_audio_params_round_trip_all_fields() {
        for expected in [
            GameAudioParams::default(),
            GameAudioParams {
                max_level_db: -36.0,
                quiet_boost: 0.0,
                profile: GameProfile::Footsteps,
                smooth_loud_peaks: false,
            },
            GameAudioParams {
                max_level_db: -0.5,
                quiet_boost: 1.0,
                profile: GameProfile::Cinematic,
                smooth_loud_peaks: true,
            },
        ] {
            let actual = GameAudioSpec::unpack(GameAudioSpec::pack(expected));
            assert!((actual.max_level_db - expected.max_level_db).abs() < 1.0e-5);
            assert!((actual.quiet_boost - expected.quiet_boost).abs() < 0.005);
            assert_eq!(actual.profile, expected.profile);
            assert_eq!(actual.smooth_loud_peaks, expected.smooth_loud_peaks);
        }
    }
}
