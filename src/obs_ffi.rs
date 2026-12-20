//! Minimal, exact FFI bindings to OBS Studio 33.0.3 (`obs.dll`).
//!
//! Symbols are resolved at runtime from the already-loaded `obs.dll` via
//! `kernel32.dll` (`GetModuleHandleA` / `GetProcAddress`), so the plugin needs
//! no import library or C toolchain to compile.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_double, c_int, c_longlong, c_void, CStr, CString};
use std::sync::OnceLock;

/// Matches `LIBOBS_API_VER` for OBS Studio 33.0.3 (`(33 << 24) | (0 << 16) | 3`).
pub const LIBOBS_API_VER: u32 = (33 << 24) | 3;

pub const MAX_AV_PLANES: usize = 8;

pub const OBS_SOURCE_TYPE_FILTER: u32 = 1;
pub const OBS_SOURCE_AUDIO: u32 = 1 << 1;

pub const OBS_COMBO_FORMAT_INT: i32 = 1;
pub const OBS_COMBO_TYPE_LIST: i32 = 2;

pub const LOG_ERROR: c_int = 100;
pub const LOG_WARNING: c_int = 200;
pub const LOG_INFO: c_int = 300;

#[repr(C)]
pub struct ObsModule {
    _private: [u8; 0],
}

#[repr(C)]
pub struct ObsSource {
    _private: [u8; 0],
}

#[repr(C)]
pub struct ObsData {
    _private: [u8; 0],
}

#[repr(C)]
pub struct ObsProperties {
    _private: [u8; 0],
}

#[repr(C)]
pub struct ObsProperty {
    _private: [u8; 0],
}

#[repr(C)]
pub struct AudioOutput {
    _private: [u8; 0],
}

/// Exact layout of `struct obs_audio_data` from OBS 33.0.3 `libobs/obs.h`.
#[repr(C)]
pub struct ObsAudioData {
    pub data: [*mut u8; MAX_AV_PLANES],
    pub frames: u32,
    pub timestamp: u64,
}

/// Exact layout of `struct obs_source_info` (all 54 fields) from OBS 33.0.3
/// `libobs/obs-source.h`. Unused callback pointers remain `None` (null).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObsSourceInfo {
    pub id: *const c_char,
    pub type_: u32,
    pub output_flags: u32,

    pub get_name: Option<unsafe extern "C" fn(type_data: *mut c_void) -> *const c_char>,
    pub create:
        Option<unsafe extern "C" fn(settings: *mut ObsData, source: *mut ObsSource) -> *mut c_void>,
    pub destroy: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub get_width: Option<unsafe extern "C" fn(data: *mut c_void) -> u32>,
    pub get_height: Option<unsafe extern "C" fn(data: *mut c_void) -> u32>,

    pub get_defaults: Option<unsafe extern "C" fn(settings: *mut ObsData)>,
    pub get_properties: Option<unsafe extern "C" fn(data: *mut c_void) -> *mut ObsProperties>,
    pub update: Option<unsafe extern "C" fn(data: *mut c_void, settings: *mut ObsData)>,

    pub activate: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub deactivate: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub show: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub hide: Option<unsafe extern "C" fn(data: *mut c_void)>,

    pub video_tick: Option<unsafe extern "C" fn(data: *mut c_void, seconds: f32)>,
    pub video_render: Option<unsafe extern "C" fn(data: *mut c_void, effect: *mut c_void)>,
    pub filter_video:
        Option<unsafe extern "C" fn(data: *mut c_void, frame: *mut c_void) -> *mut c_void>,
    pub filter_audio: Option<
        unsafe extern "C" fn(data: *mut c_void, audio: *mut ObsAudioData) -> *mut ObsAudioData,
    >,

    pub enum_active_sources: Option<
        unsafe extern "C" fn(data: *mut c_void, enum_callback: *mut c_void, param: *mut c_void),
    >,
    pub save: Option<unsafe extern "C" fn(data: *mut c_void, settings: *mut ObsData)>,
    pub load: Option<unsafe extern "C" fn(data: *mut c_void, settings: *mut ObsData)>,

    pub mouse_click: Option<
        unsafe extern "C" fn(
            data: *mut c_void,
            event: *const c_void,
            type_: i32,
            mouse_up: bool,
            click_count: u32,
        ),
    >,
    pub mouse_move:
        Option<unsafe extern "C" fn(data: *mut c_void, event: *const c_void, mouse_leave: bool)>,
    pub mouse_wheel: Option<
        unsafe extern "C" fn(
            data: *mut c_void,
            event: *const c_void,
            x_delta: c_int,
            y_delta: c_int,
        ),
    >,
    pub focus: Option<unsafe extern "C" fn(data: *mut c_void, focus: bool)>,
    pub key_click:
        Option<unsafe extern "C" fn(data: *mut c_void, event: *const c_void, key_up: bool)>,

    pub filter_remove: Option<unsafe extern "C" fn(data: *mut c_void, source: *mut ObsSource)>,

    pub type_data: *mut c_void,
    pub free_type_data: Option<unsafe extern "C" fn(type_data: *mut c_void)>,

    pub audio_render: Option<
        unsafe extern "C" fn(
            data: *mut c_void,
            ts_out: *mut u64,
            audio_output: *mut c_void,
            mixers: u32,
            channels: usize,
            sample_rate: usize,
        ) -> bool,
    >,

    pub enum_all_sources: Option<
        unsafe extern "C" fn(data: *mut c_void, enum_callback: *mut c_void, param: *mut c_void),
    >,

    pub transition_start: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub transition_stop: Option<unsafe extern "C" fn(data: *mut c_void)>,

    pub get_defaults2: Option<unsafe extern "C" fn(type_data: *mut c_void, settings: *mut ObsData)>,
    pub get_properties2: Option<
        unsafe extern "C" fn(data: *mut c_void, type_data: *mut c_void) -> *mut ObsProperties,
    >,

    pub audio_mix: Option<
        unsafe extern "C" fn(
            data: *mut c_void,
            ts_out: *mut u64,
            audio_output: *mut c_void,
            channels: usize,
            sample_rate: usize,
        ) -> bool,
    >,

    pub icon_type: i32,

    pub media_play_pause: Option<unsafe extern "C" fn(data: *mut c_void, pause: bool)>,
    pub media_restart: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub media_stop: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub media_next: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub media_previous: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub media_get_duration: Option<unsafe extern "C" fn(data: *mut c_void) -> i64>,
    pub media_get_time: Option<unsafe extern "C" fn(data: *mut c_void) -> i64>,
    pub media_set_time: Option<unsafe extern "C" fn(data: *mut c_void, milliseconds: i64)>,
    pub media_get_state: Option<unsafe extern "C" fn(data: *mut c_void) -> i32>,

    pub version: u32,
    pub unversioned_id: *const c_char,

    pub missing_files: Option<unsafe extern "C" fn(data: *mut c_void) -> *mut c_void>,
    pub video_get_color_space: Option<
        unsafe extern "C" fn(data: *mut c_void, count: usize, preferred_spaces: *const i32) -> i32,
    >,
    pub filter_add: Option<unsafe extern "C" fn(data: *mut c_void, source: *mut ObsSource)>,

    pub get_dark_icon: Option<unsafe extern "C" fn(type_data: *mut c_void) -> *const c_char>,
    pub get_light_icon: Option<unsafe extern "C" fn(type_data: *mut c_void) -> *const c_char>,
}

impl Default for ObsSourceInfo {
    fn default() -> Self {
        // SAFETY: All fields are pointers, Option<fn>, or integer scalars where 0 is valid.
        unsafe { std::mem::zeroed() }
    }
}

// SAFETY: Function pointers inside ObsSourceInfo are immutable after creation and
// `obs_register_source_s` only reads them from the main thread.
unsafe impl Sync for ObsSourceInfo {}
unsafe impl Send for ObsSourceInfo {}

/// Runtime-resolved table of `obs.dll` functions used by this plugin.
pub struct ObsApi {
    pub obs_register_source_s: unsafe extern "C" fn(info: *const ObsSourceInfo, size: usize),
    pub obs_get_audio: unsafe extern "C" fn() -> *mut AudioOutput,
    pub audio_output_get_sample_rate: unsafe extern "C" fn(audio: *const AudioOutput) -> u32,
    pub audio_output_get_channels: unsafe extern "C" fn(audio: *const AudioOutput) -> usize,

    pub obs_data_set_default_int:
        unsafe extern "C" fn(data: *mut ObsData, name: *const c_char, val: c_longlong),
    pub obs_data_set_default_double:
        unsafe extern "C" fn(data: *mut ObsData, name: *const c_char, val: c_double),
    pub obs_data_set_default_bool:
        unsafe extern "C" fn(data: *mut ObsData, name: *const c_char, val: bool),

    pub obs_data_get_int:
        unsafe extern "C" fn(data: *mut ObsData, name: *const c_char) -> c_longlong,
    pub obs_data_get_double:
        unsafe extern "C" fn(data: *mut ObsData, name: *const c_char) -> c_double,
    pub obs_data_get_bool: unsafe extern "C" fn(data: *mut ObsData, name: *const c_char) -> bool,

    pub obs_properties_create: unsafe extern "C" fn() -> *mut ObsProperties,
    pub obs_properties_add_int_slider: unsafe extern "C" fn(
        props: *mut ObsProperties,
        name: *const c_char,
        description: *const c_char,
        min: c_int,
        max: c_int,
        step: c_int,
    ) -> *mut ObsProperty,
    pub obs_properties_add_float_slider: unsafe extern "C" fn(
        props: *mut ObsProperties,
        name: *const c_char,
        description: *const c_char,
        min: c_double,
        max: c_double,
        step: c_double,
    ) -> *mut ObsProperty,
    pub obs_properties_add_bool: unsafe extern "C" fn(
        props: *mut ObsProperties,
        name: *const c_char,
        description: *const c_char,
    ) -> *mut ObsProperty,
    pub obs_properties_add_list: unsafe extern "C" fn(
        props: *mut ObsProperties,
        name: *const c_char,
        description: *const c_char,
        combo_type: i32,
        combo_format: i32,
    ) -> *mut ObsProperty,

    pub obs_property_list_add_int:
        unsafe extern "C" fn(p: *mut ObsProperty, name: *const c_char, val: c_longlong) -> usize,
    pub obs_property_int_set_suffix:
        unsafe extern "C" fn(p: *mut ObsProperty, suffix: *const c_char),
    pub obs_property_float_set_suffix:
        unsafe extern "C" fn(p: *mut ObsProperty, suffix: *const c_char),
    pub obs_property_set_long_description:
        unsafe extern "C" fn(p: *mut ObsProperty, long_description: *const c_char),

    pub blog: Option<unsafe extern "C" fn(log_level: c_int, format: *const c_char, ...)>,
}

// SAFETY: `ObsApi` holds only immutable OS function pointers from loaded `obs.dll`.
unsafe impl Sync for ObsApi {}
unsafe impl Send for ObsApi {}

static OBS_API: OnceLock<ObsApi> = OnceLock::new();

#[cfg(target_os = "windows")]
extern "system" {
    fn GetModuleHandleA(lp_module_name: *const c_char) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
}

#[cfg(target_os = "windows")]
unsafe fn load_symbol<T: Copy>(module: *mut c_void, name: &CStr) -> Result<T, &'static str> {
    let ptr = GetProcAddress(module, name.as_ptr());
    if ptr.is_null() {
        return Err("missing required obs.dll symbol");
    }
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
    Ok(std::mem::transmute_copy(&ptr))
}

#[cfg(target_os = "windows")]
unsafe fn load_optional_symbol<T: Copy>(module: *mut c_void, name: &CStr) -> Option<T> {
    let ptr = GetProcAddress(module, name.as_ptr());
    if ptr.is_null() {
        return None;
    }
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
    Some(std::mem::transmute_copy(&ptr))
}

impl ObsApi {
    /// Resolves `obs.dll` exports once during `obs_module_load`.
    #[cfg(target_os = "windows")]
    pub unsafe fn init() -> Result<&'static ObsApi, &'static str> {
        if let Some(api) = OBS_API.get() {
            return Ok(api);
        }

        let obs_dll = GetModuleHandleA(c"obs.dll".as_ptr());
        if obs_dll.is_null() {
            return Err("obs.dll not loaded in current process");
        }

        let api = ObsApi {
            obs_register_source_s: load_symbol(obs_dll, c"obs_register_source_s")?,
            obs_get_audio: load_symbol(obs_dll, c"obs_get_audio")?,
            audio_output_get_sample_rate: load_symbol(obs_dll, c"audio_output_get_sample_rate")?,
            audio_output_get_channels: load_symbol(obs_dll, c"audio_output_get_channels")?,

            obs_data_set_default_int: load_symbol(obs_dll, c"obs_data_set_default_int")?,
            obs_data_set_default_double: load_symbol(obs_dll, c"obs_data_set_default_double")?,
            obs_data_set_default_bool: load_symbol(obs_dll, c"obs_data_set_default_bool")?,

            obs_data_get_int: load_symbol(obs_dll, c"obs_data_get_int")?,
            obs_data_get_double: load_symbol(obs_dll, c"obs_data_get_double")?,
            obs_data_get_bool: load_symbol(obs_dll, c"obs_data_get_bool")?,

            obs_properties_create: load_symbol(obs_dll, c"obs_properties_create")?,
            obs_properties_add_int_slider: load_symbol(obs_dll, c"obs_properties_add_int_slider")?,
            obs_properties_add_float_slider: load_symbol(
                obs_dll,
                c"obs_properties_add_float_slider",
            )?,
            obs_properties_add_bool: load_symbol(obs_dll, c"obs_properties_add_bool")?,
            obs_properties_add_list: load_symbol(obs_dll, c"obs_properties_add_list")?,

            obs_property_list_add_int: load_symbol(obs_dll, c"obs_property_list_add_int")?,
            obs_property_int_set_suffix: load_symbol(obs_dll, c"obs_property_int_set_suffix")?,
            obs_property_float_set_suffix: load_symbol(obs_dll, c"obs_property_float_set_suffix")?,
            obs_property_set_long_description: load_symbol(
                obs_dll,
                c"obs_property_set_long_description",
            )?,

            blog: load_optional_symbol(obs_dll, c"blog"),
        };

        let _ = OBS_API.set(api);
        OBS_API.get().ok_or("failed to store ObsApi")
    }

    #[cfg(not(target_os = "windows"))]
    pub unsafe fn init() -> Result<&'static ObsApi, &'static str> {
        Err("runtime obs.dll loading is only supported on Windows")
    }

    #[inline]
    pub fn get() -> Option<&'static ObsApi> {
        OBS_API.get()
    }

    /// Logs a plain string message safely through OBS's `blog(level, "%s", msg)`.
    pub fn log_str(&self, level: c_int, msg: &str) {
        if let Some(blog_fn) = self.blog {
            if let Ok(c_msg) = CString::new(msg) {
                unsafe {
                    blog_fn(level, c"%s".as_ptr(), c_msg.as_ptr());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn obs_audio_data_abi_matches_obs33() {
        assert_eq!(size_of::<ObsAudioData>(), 80);
        assert_eq!(offset_of!(ObsAudioData, data), 0);
        assert_eq!(offset_of!(ObsAudioData, frames), 64);
        assert_eq!(offset_of!(ObsAudioData, timestamp), 72);
    }

    #[test]
    fn obs_source_info_abi_matches_obs33() {
        assert_eq!(offset_of!(ObsSourceInfo, id), 0);
        assert_eq!(offset_of!(ObsSourceInfo, type_), 8);
        assert_eq!(offset_of!(ObsSourceInfo, output_flags), 12);
        assert_eq!(offset_of!(ObsSourceInfo, get_name), 16);
        assert_eq!(offset_of!(ObsSourceInfo, create), 24);
        assert_eq!(offset_of!(ObsSourceInfo, destroy), 32);
        assert_eq!(offset_of!(ObsSourceInfo, get_defaults), 56);
        assert_eq!(offset_of!(ObsSourceInfo, get_properties), 64);
        assert_eq!(offset_of!(ObsSourceInfo, update), 72);
        assert_eq!(offset_of!(ObsSourceInfo, filter_audio), 136);
        assert_eq!(offset_of!(ObsSourceInfo, filter_remove), 208);
        assert_eq!(offset_of!(ObsSourceInfo, get_defaults2), 264);
        assert_eq!(offset_of!(ObsSourceInfo, get_properties2), 272);
        assert_eq!(offset_of!(ObsSourceInfo, icon_type), 288);
        assert_eq!(offset_of!(ObsSourceInfo, version), 368);
        assert_eq!(offset_of!(ObsSourceInfo, unversioned_id), 376);
        assert_eq!(offset_of!(ObsSourceInfo, filter_add), 400);
        assert_eq!(offset_of!(ObsSourceInfo, get_dark_icon), 408);
        assert_eq!(offset_of!(ObsSourceInfo, get_light_icon), 416);
        assert_eq!(size_of::<ObsSourceInfo>(), 424);
    }
}
