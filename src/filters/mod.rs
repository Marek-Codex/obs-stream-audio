//! Unified OBS Studio audio filter glue and individual filter registrations.
//!
//! All five filters share one monomorphized `FilterInstance<S>` lifecycle shim
//! with lock-free `AtomicU64` parameter passing and serialized `UnsafeCell`
//! DSP processor access.

pub mod game_audio;
pub mod media_alerts;
pub mod music_bed;
pub mod vocal_clarity;
pub mod voice_chat;

use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::obs_ffi::{
    ObsApi, ObsAudioData, ObsData, ObsProperties, ObsSource, ObsSourceInfo, LOG_INFO,
    MAX_AV_PLANES, OBS_SOURCE_AUDIO, OBS_SOURCE_TYPE_FILTER,
};

pub(crate) trait AudioFilterSpec: Sized + 'static {
    type Params: Copy;
    type Processor;

    const ID: &'static CStr;
    const NAME: &'static CStr;
    const LOG_NAME: &'static str;

    fn pack(params: Self::Params) -> u64;
    fn unpack(packed: u64) -> Self::Params;
    unsafe fn read_settings(api: &ObsApi, settings: *mut ObsData) -> Self::Params;
    unsafe fn set_defaults(api: &ObsApi, settings: *mut ObsData);
    unsafe fn build_properties(api: &ObsApi, props: *mut ObsProperties);
    fn create_processor(
        sample_rate: u32,
        channels: usize,
        initial: Self::Params,
    ) -> Self::Processor;
    fn process_audio(
        processor: &mut Self::Processor,
        sample_rate: u32,
        channels: &mut [&mut [f32]],
        params: Self::Params,
    ) -> u64;
}

struct FilterInstance<S: AudioFilterSpec> {
    params: AtomicU64,
    sample_rate: AtomicU32,
    channels: AtomicU32,
    // OBS serializes audio callbacks per source. Settings callbacks only touch atomics.
    processor: UnsafeCell<S::Processor>,
}

/// Queries OBS's active audio output format, falling back to 48 kHz stereo.
unsafe fn query_obs_audio(api: &ObsApi) -> (u32, usize) {
    let audio = (api.obs_get_audio)();
    if audio.is_null() {
        return (48_000, 2);
    }
    let sr = (api.audio_output_get_sample_rate)(audio);
    let ch = (api.audio_output_get_channels)(audio);
    (
        if sr >= 8_000 { sr } else { 48_000 },
        ch.clamp(1, MAX_AV_PLANES),
    )
}

/// Extracts aligned planar mutable f32 channel slices from an `ObsAudioData` frame.
unsafe fn extract_audio_planes(
    audio_ref: &mut ObsAudioData,
    max_ch: usize,
) -> ([&mut [f32]; MAX_AV_PLANES], usize) {
    let frames = audio_ref.frames as usize;
    let mut slices: [&mut [f32]; MAX_AV_PLANES] = [
        &mut [],
        &mut [],
        &mut [],
        &mut [],
        &mut [],
        &mut [],
        &mut [],
        &mut [],
    ];
    let mut count = 0usize;
    for ptr in audio_ref.data.iter().take(max_ch.clamp(1, MAX_AV_PLANES)) {
        if !ptr.is_null() {
            let fptr = *ptr as *mut f32;
            if fptr.is_aligned() {
                slices[count] = std::slice::from_raw_parts_mut(fptr, frames);
                count += 1;
            }
        }
    }
    (slices, count)
}

unsafe extern "C" fn filter_get_name<S: AudioFilterSpec>(_type_data: *mut c_void) -> *const c_char {
    S::NAME.as_ptr()
}

unsafe extern "C" fn filter_create<S: AudioFilterSpec>(
    settings: *mut ObsData,
    _source: *mut ObsSource,
) -> *mut c_void {
    let Some(api) = ObsApi::get() else {
        return std::ptr::null_mut();
    };
    let (sample_rate, channels) = query_obs_audio(api);
    let initial = S::read_settings(api, settings);
    let instance = Box::new(FilterInstance::<S> {
        params: AtomicU64::new(S::pack(initial)),
        sample_rate: AtomicU32::new(sample_rate),
        channels: AtomicU32::new(channels as u32),
        processor: UnsafeCell::new(S::create_processor(sample_rate, channels, initial)),
    });

    api.log_str(
        LOG_INFO,
        &format!(
            "[obs-stream-audio] Created {} ({sample_rate} Hz, {channels} ch)",
            S::LOG_NAME
        ),
    );
    Box::into_raw(instance) as *mut c_void
}

unsafe extern "C" fn filter_destroy<S: AudioFilterSpec>(data: *mut c_void) {
    if !data.is_null() {
        drop(Box::from_raw(data as *mut FilterInstance<S>));
    }
}

unsafe extern "C" fn filter_get_defaults<S: AudioFilterSpec>(settings: *mut ObsData) {
    let (Some(api), false) = (ObsApi::get(), settings.is_null()) else {
        return;
    };
    S::set_defaults(api, settings);
}

unsafe extern "C" fn filter_get_properties<S: AudioFilterSpec>(
    _data: *mut c_void,
) -> *mut ObsProperties {
    let Some(api) = ObsApi::get() else {
        return std::ptr::null_mut();
    };
    let props = (api.obs_properties_create)();
    if !props.is_null() {
        S::build_properties(api, props);
    }
    props
}

unsafe extern "C" fn filter_update<S: AudioFilterSpec>(data: *mut c_void, settings: *mut ObsData) {
    let (Some(api), false, false) = (ObsApi::get(), data.is_null(), settings.is_null()) else {
        return;
    };
    let filter = &*(data as *const FilterInstance<S>);
    let (sr, ch) = query_obs_audio(api);
    filter.sample_rate.store(sr, Ordering::Release);
    filter.channels.store(ch as u32, Ordering::Release);
    filter
        .params
        .store(S::pack(S::read_settings(api, settings)), Ordering::Release);
}

unsafe extern "C" fn filter_audio<S: AudioFilterSpec>(
    data: *mut c_void,
    audio: *mut ObsAudioData,
) -> *mut ObsAudioData {
    if data.is_null() || audio.is_null() {
        return audio;
    }

    let filter = &*(data as *const FilterInstance<S>);
    let audio_ref = &mut *audio;
    if audio_ref.frames == 0 {
        return audio;
    }

    let max_ch = filter.channels.load(Ordering::Acquire) as usize;
    let (mut slices, count) = extract_audio_planes(audio_ref, max_ch);
    if count == 0 {
        return audio;
    }

    let sample_rate = filter.sample_rate.load(Ordering::Acquire);
    let params = S::unpack(filter.params.load(Ordering::Acquire));
    let processor = &mut *filter.processor.get();
    let latency_ns = S::process_audio(processor, sample_rate, &mut slices[..count], params);

    if latency_ns > 0 {
        audio_ref.timestamp = audio_ref.timestamp.saturating_sub(latency_ns);
    }

    audio
}

pub(crate) fn build_source_info<S: AudioFilterSpec>() -> ObsSourceInfo {
    ObsSourceInfo {
        id: S::ID.as_ptr(),
        type_: OBS_SOURCE_TYPE_FILTER,
        output_flags: OBS_SOURCE_AUDIO,
        get_name: Some(filter_get_name::<S>),
        create: Some(filter_create::<S>),
        destroy: Some(filter_destroy::<S>),
        get_defaults: Some(filter_get_defaults::<S>),
        get_properties: Some(filter_get_properties::<S>),
        update: Some(filter_update::<S>),
        filter_audio: Some(filter_audio::<S>),
        ..ObsSourceInfo::default()
    }
}
