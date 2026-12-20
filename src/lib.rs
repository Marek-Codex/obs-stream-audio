//! Native OBS Studio 33.x Stream Audio Suite plugin v1.0.0.
//! Registers five individual audio filters directly in OBS's `+` menu:
//! - `Vocal Clarity` (`obs_vocal_clarity_filter`, default `-5.0 dB`)
//! - `Voice Chat` (`obs_voice_chat_filter`, default `-10.0 dB`)
//! - `Media & Alerts` (`obs_media_alerts_filter`, default `-10.0 dB`)
//! - `Game Audio` (`obs_game_audio_filter`, default `-15.0 dB`)
//! - `Music Bed` (`obs_music_bed_filter`, default `-25.0 dB`)

mod dsp;
mod filters;
mod obs_ffi;

use std::ffi::c_char;
use std::sync::atomic::{AtomicPtr, Ordering};

use obs_ffi::{ObsApi, ObsModule, ObsSourceInfo, LIBOBS_API_VER, LOG_INFO};

static OBS_MODULE_PTR: AtomicPtr<ObsModule> = AtomicPtr::new(std::ptr::null_mut());

fn all_source_infos() -> [ObsSourceInfo; 5] {
    [
        filters::vocal_clarity::build_source_info(),
        filters::voice_chat::build_source_info(),
        filters::media_alerts::build_source_info(),
        filters::game_audio::build_source_info(),
        filters::music_bed::build_source_info(),
    ]
}

/// Stores the module pointer provided by OBS.
///
/// # Safety
/// OBS must supply a valid module pointer for the lifetime of the module.
#[no_mangle]
pub unsafe extern "C" fn obs_module_set_pointer(module: *mut ObsModule) {
    OBS_MODULE_PTR.store(module, Ordering::Release);
}

#[no_mangle]
pub extern "C" fn obs_module_ver() -> u32 {
    LIBOBS_API_VER
}

/// Registers all five audio filters with the host.
///
/// # Safety
/// Call only from OBS after libobs is loaded and initialized.
#[no_mangle]
pub unsafe extern "C" fn obs_module_load() -> bool {
    let api = match ObsApi::init() {
        Ok(api) => api,
        Err(_) => return false,
    };

    let size = std::mem::size_of::<ObsSourceInfo>();
    for info in &all_source_infos() {
        (api.obs_register_source_s)(info, size);
    }

    api.log_str(
        LOG_INFO,
        "[obs-stream-audio] Loaded Stream Audio Suite v1.0.0 (Vocal Clarity, Voice Chat, Media & Alerts, Game Audio, Music Bed)",
    );
    true
}

#[no_mangle]
pub extern "C" fn obs_module_unload() {}

#[no_mangle]
pub extern "C" fn obs_module_name() -> *const c_char {
    c"Stream Audio Suite".as_ptr()
}

#[no_mangle]
pub extern "C" fn obs_module_description() -> *const c_char {
    c"Unified lightweight audio filter suite: Vocal Clarity, Voice Chat, Media & Alerts, Game Audio, and Music Bed."
        .as_ptr()
}

#[no_mangle]
pub extern "C" fn obs_module_author() -> *const c_char {
    c"Plexus Forge (MarekCodex)".as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obs_ffi::{OBS_SOURCE_AUDIO, OBS_SOURCE_TYPE_FILTER};
    use std::collections::HashSet;
    use std::ffi::CStr;

    #[test]
    fn registered_filters_are_unique_and_complete() {
        let infos = all_source_infos();
        let expected_ids = [
            "obs_vocal_clarity_filter",
            "obs_voice_chat_filter",
            "obs_media_alerts_filter",
            "obs_game_audio_filter",
            "obs_music_bed_filter",
        ];
        let mut seen_ids = HashSet::new();
        let mut seen_names = HashSet::new();

        for (info, expected_id) in infos.iter().zip(expected_ids.iter()) {
            assert_eq!(info.type_, OBS_SOURCE_TYPE_FILTER);
            assert_eq!(info.output_flags, OBS_SOURCE_AUDIO);
            assert!(info.create.is_some());
            assert!(info.destroy.is_some());
            assert!(info.get_defaults.is_some());
            assert!(info.get_properties.is_some());
            assert!(info.update.is_some());
            assert!(info.filter_audio.is_some());

            let get_name = info.get_name.expect("get_name callback missing");
            let (id, name) = unsafe {
                (
                    CStr::from_ptr(info.id).to_str().expect("valid UTF-8 id"),
                    CStr::from_ptr(get_name(std::ptr::null_mut()))
                        .to_str()
                        .expect("valid UTF-8 name"),
                )
            };
            assert_eq!(id, *expected_id);
            assert!(!name.is_empty());
            assert!(seen_ids.insert(id), "duplicate filter id: {id}");
            assert!(seen_names.insert(name), "duplicate filter name: {name}");
        }
    }
}
