//! A test-owned stand-in for an NDI runtime library.
//!
//! The loader and ownership tests compile this file into a shared library with
//! `rustc` and load it through the crate. It includes the crate's vendored
//! bindings, so every exported function is checked against the declaration the
//! crate's own tables are checked against. It performs no discovery and no network I/O.
//!
//! Variants are selected with `--cfg`:
//!
//! * `fake_objects` — senders, receivers, routers and advertisers are real
//!   allocations whose lifecycle is written to the file named by
//!   `GRAFTON_FAKE_NDI_LOG`, and the optional sender-metadata, routing and
//!   advertiser functions are exported. Registrations log the flags they were
//!   given, and a receiver's input-group name is read only when its
//!   registration ends. `GRAFTON_FAKE_RETAIN_SOURCES=1` retains failover,
//!   routing and receiver connection descriptor pointers for later reads.
//!   `GRAFTON_FAKE_VALIDATE_VIDEO_COPY=1` makes ordinary
//!   async sends retain and check each frame's first pixel until synchronization;
//! * `fake_discovery` — export the sender and receiver listener functions over
//!   a fixed membership whose identifiers and text are partly not UTF-8, and
//!   log every identifier passed back, byte for byte. An event batch holds
//!   `GRAFTON_FAKE_EVENT_COUNT` events (two by default), or reports a null
//!   pointer with a positive count with `GRAFTON_FAKE_NULL_EVENT_BATCH=1`.
//!   `GRAFTON_FAKE_DISCOVERY_MALFORMED` omits one sender, receiver or event
//!   through an over-limit string or null nested array with a positive count.
//!   `GRAFTON_FAKE_DISCOVERY_ARRAY=groups|streams|commands` supplies a nested
//!   snapshot array whose native storage fits but whose owned copy does not;
//! * `fake_advanced` — also export the Advanced SDK entry points;
//! * `fake_finder` — return the bounded-resource Finder fixtures in
//!   `fake_finder.rs`, selected by `GRAFTON_FAKE_FINDER_CASE`;
//! * `fake_changes` — consumable Finder and Advanced keyframe changes, with
//!   explicit source announcements and one native wake per change;
//! * `fake_tally` — poll/wait share a consumable tally change on each sender;
//! * `fake_blocking_connect` — hold the `Blocked` receiver connection request
//!   between `entered` and `release` files in `GRAFTON_FAKE_CONNECT_GATE`;
//! * `fake_receiver_targets` — log both target fields, including null pointers;
//! * `fake_capability_descriptors` — log send and receiver format gates, and
//!   validated AV-sync descriptors after checking synchronization availability;
//! * `fake_capture` — script native media/notification delivery with
//!   `GRAFTON_FAKE_CAPTURE_SCRIPT`; only active rows/channels are initialized;
//! * `fake_receiver_controls` — clocked capture, stream controls and KVM log
//!   the exact receiver/synchronizer instances, without sending local input;
//! * `fake_receiver_v4` — also export only `NDIlib_recv_create_v4`, as a newer
//!   Standard runtime might;
//! * `fake_omit_required` — omit one required function;
//! * `fake_constructor` — write `GRAFTON_REJECTED_CONSTRUCTOR_MARKER` when
//!   the library is loaded, to distinguish refusal from opening and rejecting;
//! * `fake_plt_runtime` — on x86-64, make receiver creation jump through its
//!   PLT to an exported v4 function, matching the Advanced runtime's self-call;
//! * `fake_configured_creation` — also export the Advanced entry points that
//!   create a router, advertisers and listeners with a configuration. Each
//!   logs `<entry point>` and creates nothing. Without `fake_objects` and
//!   `fake_discovery`, the core functions those objects go on to use are
//!   missing.
//!
//! Like the SDK, advertisers and listeners are created only for a Discovery
//! Server address; this runtime has no configuration to supply one.
//!
//! `FAKE_NDI_VERSION` in the compiler's environment replaces the version text.
//! `--cfg fake_long_version` replaces it with a string whose terminator lies
//! one byte past the 4 MiB the crate reads of one SDK string.
//!
//! Three variables are read each time the function they affect is called, so
//! a test can change the outcome while the library is loaded:
//! `GRAFTON_FAKE_NDI_INITIALIZE=fail` makes initialization fail,
//! `GRAFTON_FAKE_NDI_CPU=unsupported` makes the runtime report a CPU it
//! cannot run on, and `GRAFTON_FAKE_ADVERTISER_REMOVE=refuse` makes the
//! advertisers remove nothing and return false, as the SDK does for an object
//! it does not know.

#![allow(non_snake_case, clippy::missing_safety_doc)]

// Generated SDK declarations intentionally include APIs outside this fake
// library; only the exported implementations below are test-owned code.
#[rustfmt::skip]
#[path = "../../src/sys/bindings.rs"]
#[allow(non_upper_case_globals, non_camel_case_types, dead_code, unused_imports)]
mod bindings;
#[rustfmt::skip]
#[path = "../../src/sys/declarations.rs"]
#[allow(dead_code)]
mod declarations;

use bindings::*;
#[cfg(fake_objects)]
use std::ffi::c_void;
use std::ffi::CStr;
use std::{
    ffi::{c_char, CString},
    io::Write,
    sync::OnceLock,
};

/// Append one lifecycle event to the log the test named.
fn log(operation: &str) {
    let Some(path) = std::env::var_os("GRAFTON_FAKE_NDI_LOG") else {
        return;
    };
    // Formatting may use more than one append; keep a complete event and its
    // newline together when native callbacks and snapshots log concurrently.
    static LOG: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{operation}");
    }
}

#[cfg(fake_config_lending)]
fn log_configuration(kind: &str, config: *const c_char) {
    log(&format!("config:{kind}:{config:p}"));
}

#[cfg(fake_constructor)]
extern "C" fn mark_load() {
    if let Some(path) = std::env::var_os("GRAFTON_REJECTED_CONSTRUCTOR_MARKER") {
        std::fs::write(path, b"native constructor ran\n").unwrap();
    }
}
#[cfg(fake_constructor)]
#[used]
#[link_section = ".init_array"]
static INITIALIZE: extern "C" fn() = mark_load;

/// A string argument as the bytes it holds, or `null`.
#[cfg(any(fake_objects, fake_discovery))]
unsafe fn bytes(text: *const c_char) -> String {
    if text.is_null() {
        return "null".into();
    }
    unsafe { CStr::from_ptr(text) }
        .to_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Whether creation settings name a Discovery Server, which the SDK needs
/// before it creates an advertiser or a listener.
#[cfg(any(fake_objects, fake_discovery))]
macro_rules! names_a_server {
    ($settings:expr) => {
        !cfg!(fake_refuse_server_creation)
            && !$settings.is_null()
            && !unsafe { (*$settings).p_url_address }.is_null()
    };
}

/// Export functions under their SDK names, each checked against the vendored
/// declaration of the same name.
macro_rules! export {
    ($(fn $name:ident($($argument:tt: $type:ty),* $(,)?) $(-> $return:ty)? $body:block)+) => {$(
        #[no_mangle]
        pub unsafe extern "C" fn $name($($argument: $type),*) $(-> $return)? $body
        const _: unsafe extern "C" fn($($type),*) $(-> $return)? = declarations::$name;
    )+};
}

/// Export functions that do nothing and return zero, false or null.
macro_rules! stub {
    ($(fn $name:ident($($argument:ident: $type:ty),* $(,)?) $(-> $return:ty)?;)+) => {
        export! {$(
            fn $name($(_: $type),*) $(-> $return)? {
                // SAFETY: every stubbed return type is an integer, a boolean or
                // a raw pointer, for which all-zero bytes are a valid value.
                unsafe { std::mem::zeroed() }
            }
        )+}
    };
}

export! {
    fn NDIlib_initialize() -> bool {
        log("initialize");
        std::env::var_os("GRAFTON_FAKE_NDI_INITIALIZE").is_none_or(|outcome| outcome != "fail")
    }

    fn NDIlib_destroy() {
        log("destroy");
    }

    fn NDIlib_version() -> *const c_char {
        static VERSION: OnceLock<CString> = OnceLock::new();
        VERSION
            .get_or_init(|| {
                if cfg!(fake_long_version) {
                    // 4 MiB of text, then the terminator.
                    let text = vec![b'6'; 4 * 1024 * 1024];
                    return CString::new(text).expect("the text has no NUL");
                }
                let version = option_env!("FAKE_NDI_VERSION").unwrap_or("NDI SDK TEST 6.3.2.0");
                CString::new(version).expect("version text has no interior NUL")
            })
            .as_ptr()
    }

    fn NDIlib_is_supported_CPU() -> bool {
        std::env::var_os("GRAFTON_FAKE_NDI_CPU").is_none_or(|cpu| cpu != "unsupported")
    }
}

// A bounded wait with optional one-shot changes for async cancellation tests.
#[cfg(fake_source_name)]
export! {
    fn NDIlib_recv_get_source_name(_p_instance: NDIlib_recv_instance_t, name: *mut *const c_char, timeout_in_ms: u32) -> bool {
        log(&format!("source-name:{timeout_in_ms}"));
        if let Some(release) = std::env::var_os("GRAFTON_FAKE_SOURCE_NAME_RELEASE_FILE") {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !std::path::Path::new(&release).exists() {
                assert!(std::time::Instant::now() < deadline, "source-name test gate was not released");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let delay = std::env::var("GRAFTON_FAKE_SOURCE_NAME_DELAY_MS")
            .unwrap_or_default().parse::<u64>().unwrap_or(0);
        std::thread::sleep(std::time::Duration::from_millis(delay.min(timeout_in_ms.into())));
        static SCRIPT: std::sync::Mutex<(String, bool)> = std::sync::Mutex::new((String::new(), false));
        let text = std::env::var("GRAFTON_FAKE_SOURCE_NAME_SCRIPT").unwrap_or_default();
        let mut script = SCRIPT.lock().unwrap();
        if script.0 != text {
            *script = (text, false);
        }
        if !script.1 {
            script.1 = true;
            if let Some((_, change)) = script.0.split_once(':') {
                let pointer = if change == "disconnected" {
                    std::ptr::null()
                } else {
                    CString::new(change).unwrap().into_raw().cast_const()
                };
                unsafe { name.write(pointer) };
                log("source-name-change");
                return true;
            }
        }
        unsafe { name.write(std::ptr::null()) };
        false
    }
    fn NDIlib_recv_free_string(_p_instance: NDIlib_recv_instance_t, name: *const c_char) {
        if !name.is_null() {
            unsafe { drop(CString::from_raw(name.cast_mut())) };
        }
    }
}

// Record native connection requests so tests can compare the remembered target
// with what actually crossed the FFI boundary, including concurrent requests.
export! {
    fn NDIlib_recv_connect(_p_instance: NDIlib_recv_instance_t, p_src: *const NDIlib_source_t) {
        let name = if p_src.is_null() {
            "<disconnected>".into()
        } else {
            let source = unsafe { &*p_src };
            if source.p_ndi_name.is_null() {
                "".into()
            } else {
                unsafe { CStr::from_ptr(source.p_ndi_name) }.to_string_lossy()
            }
        };
        log(&format!("receiver-connect:{name}"));
        #[cfg(fake_receiver_targets)]
        if let Some(source) = unsafe { p_src.as_ref() } {
            log_receiver_target("connect", source);
        }
        #[cfg(fake_blocking_connect)]
        if name == "Blocked" {
            wait_at_gate("GRAFTON_FAKE_CONNECT_GATE");
        }
        #[cfg(fake_objects)]
        unsafe { objects::connect_source(_p_instance, p_src) };
        #[cfg(fake_receiver_controls)]
        log(&format!("connect-instance:{_p_instance:p}"));
    }
}

#[cfg(fake_receiver_targets)]
fn log_receiver_target(operation: &str, source: &NDIlib_source_t) {
    let text = |pointer: *const c_char| {
        // SAFETY: the caller keeps both source fields readable through the call.
        (!pointer.is_null()).then(|| unsafe { CStr::from_ptr(pointer) })
    };
    let name = text(source.p_ndi_name);
    let address = text(unsafe { source.__bindgen_anon_1.p_url_address });
    log(&format!("receiver-{operation}-target:{name:?}:{address:?}"));
}

#[cfg(any(fake_blocking_connect, fake_capture))]
fn wait_at_gate(variable: &str) {
    let gate = std::path::PathBuf::from(std::env::var_os(variable).unwrap());
    std::fs::write(gate.join("entered"), []).unwrap();
    while !gate.join("release").exists() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[cfg(not(fake_capture))]
stub! {
    fn NDIlib_recv_capture_v3(p_instance: NDIlib_recv_instance_t, p_video_data: *mut NDIlib_video_frame_v2_t, p_audio_data: *mut NDIlib_audio_frame_v3_t, p_metadata: *mut NDIlib_metadata_frame_t, timeout_in_ms: u32) -> NDIlib_frame_type_e;
    fn NDIlib_recv_free_video_v2(p_instance: NDIlib_recv_instance_t, p_video_data: *const NDIlib_video_frame_v2_t);
    fn NDIlib_recv_free_audio_v3(p_instance: NDIlib_recv_instance_t, p_audio_data: *const NDIlib_audio_frame_v3_t);
    fn NDIlib_recv_free_metadata(p_instance: NDIlib_recv_instance_t, p_metadata: *const NDIlib_metadata_frame_t);
}

#[cfg(fake_capture)]
#[path = "fake_capture.rs"]
mod capture;

// Contract-breach modes let receive wrappers reject negative native counts.
fn negative_count() -> String {
    std::env::var("GRAFTON_FAKE_NEGATIVE_COUNT").unwrap_or_default()
}

export! {
    fn NDIlib_send_get_no_connections(_p_instance: NDIlib_send_instance_t, _timeout_in_ms: u32) -> ::std::os::raw::c_int {
        #[cfg(fake_capture)]
        if std::env::var_os("GRAFTON_FAKE_CONNECTION_GATE").is_some() {
            log(&format!("sender-wait:{_timeout_in_ms}"));
            wait_at_gate("GRAFTON_FAKE_CONNECTION_GATE");
        }
        0
    }
    fn NDIlib_recv_get_no_connections(_p_instance: NDIlib_recv_instance_t) -> ::std::os::raw::c_int {
        if negative_count() == "connections" { -1 } else { 0 }
    }
    fn NDIlib_recv_get_performance(_p_instance: NDIlib_recv_instance_t, p_total: *mut NDIlib_recv_performance_t, p_dropped: *mut NDIlib_recv_performance_t) {
        let selected = negative_count();
        let mut total = NDIlib_recv_performance_t::default();
        let mut dropped = NDIlib_recv_performance_t::default();
        match selected.as_str() {
            "received-video" => total.video_frames = i64::MIN,
            "received-audio" => total.audio_frames = i64::MIN,
            "received-metadata" => total.metadata_frames = i64::MIN,
            "dropped-video" => dropped.video_frames = i64::MIN,
            "dropped-audio" => dropped.audio_frames = i64::MIN,
            "dropped-metadata" => dropped.metadata_frames = i64::MIN,
            _ => {}
        }
        unsafe { *p_total = total; *p_dropped = dropped; }
    }
    fn NDIlib_recv_get_queue(_p_instance: NDIlib_recv_instance_t, p_total: *mut NDIlib_recv_queue_t) {
        let mut queue = NDIlib_recv_queue_t::default();
        match negative_count().as_str() {
            "queued-video" => queue.video_frames = -1,
            "queued-audio" => queue.audio_frames = -1,
            "queued-metadata" => queue.metadata_frames = -1,
            _ => {}
        }
        unsafe { *p_total = queue; }
    }
}

stub! {
    fn NDIlib_recv_send_metadata(p_instance: NDIlib_recv_instance_t, p_metadata: *const NDIlib_metadata_frame_t) -> bool;
    fn NDIlib_recv_ptz_is_supported(p_instance: NDIlib_recv_instance_t) -> bool;
    fn NDIlib_recv_ptz_zoom(p_instance: NDIlib_recv_instance_t, zoom_value: f32) -> bool;
    fn NDIlib_recv_ptz_zoom_speed(p_instance: NDIlib_recv_instance_t, zoom_speed: f32) -> bool;
    fn NDIlib_recv_ptz_pan_tilt(p_instance: NDIlib_recv_instance_t, pan_value: f32, tilt_value: f32) -> bool;
    fn NDIlib_recv_ptz_pan_tilt_speed(p_instance: NDIlib_recv_instance_t, pan_speed: f32, tilt_speed: f32) -> bool;
    fn NDIlib_recv_ptz_store_preset(p_instance: NDIlib_recv_instance_t, preset_no: ::std::os::raw::c_int) -> bool;
    fn NDIlib_recv_ptz_recall_preset(p_instance: NDIlib_recv_instance_t, preset_no: ::std::os::raw::c_int, speed: f32) -> bool;
    fn NDIlib_recv_ptz_auto_focus(p_instance: NDIlib_recv_instance_t) -> bool;
    fn NDIlib_recv_ptz_focus(p_instance: NDIlib_recv_instance_t, focus_value: f32) -> bool;
    fn NDIlib_recv_ptz_focus_speed(p_instance: NDIlib_recv_instance_t, focus_speed: f32) -> bool;
    fn NDIlib_recv_ptz_white_balance_auto(p_instance: NDIlib_recv_instance_t) -> bool;
    fn NDIlib_recv_ptz_white_balance_indoor(p_instance: NDIlib_recv_instance_t) -> bool;
    fn NDIlib_recv_ptz_white_balance_outdoor(p_instance: NDIlib_recv_instance_t) -> bool;
    fn NDIlib_recv_ptz_white_balance_oneshot(p_instance: NDIlib_recv_instance_t) -> bool;
    fn NDIlib_recv_ptz_white_balance_manual(p_instance: NDIlib_recv_instance_t, red: f32, blue: f32) -> bool;
    fn NDIlib_recv_ptz_exposure_auto(p_instance: NDIlib_recv_instance_t) -> bool;
    fn NDIlib_recv_ptz_exposure_manual(p_instance: NDIlib_recv_instance_t, exposure_level: f32) -> bool;
    fn NDIlib_recv_ptz_exposure_manual_v2(p_instance: NDIlib_recv_instance_t, iris: f32, gain: f32, shutter_speed: f32) -> bool;
    fn NDIlib_send_send_metadata(p_instance: NDIlib_send_instance_t, p_metadata: *const NDIlib_metadata_frame_t);
    fn NDIlib_send_clear_connection_metadata(p_instance: NDIlib_send_instance_t);
    fn NDIlib_send_add_connection_metadata(p_instance: NDIlib_send_instance_t, p_metadata: *const NDIlib_metadata_frame_t);
    fn NDIlib_send_get_source_name(p_instance: NDIlib_send_instance_t) -> *const NDIlib_source_t;

}

#[cfg(not(any(fake_capability_descriptors, fake_objects)))]
stub! {
    fn NDIlib_send_send_video_v2(p_instance: NDIlib_send_instance_t, p_video_data: *const NDIlib_video_frame_v2_t);
}

export! {
    fn NDIlib_send_send_audio_v3(_p_instance: NDIlib_send_instance_t, _p_audio_data: *const NDIlib_audio_frame_v3_t) {
        log("sender-audio");
    }
}

#[cfg(not(fake_tally))]
stub! {
    fn NDIlib_send_get_tally(p_instance: NDIlib_send_instance_t, p_tally: *mut NDIlib_tally_t, timeout_in_ms: u32) -> bool;
}

#[cfg(not(any(fake_receiver_controls, fake_tally)))]
stub! {
    fn NDIlib_recv_set_tally(p_instance: NDIlib_recv_instance_t, p_tally: *const NDIlib_tally_t) -> bool;
}

#[cfg(not(fake_receiver_controls))]
stub! {
    fn NDIlib_framesync_create(p_receiver: NDIlib_recv_instance_t) -> NDIlib_framesync_instance_t;
    fn NDIlib_framesync_destroy(p_instance: NDIlib_framesync_instance_t);
    fn NDIlib_framesync_capture_audio_v2(p_instance: NDIlib_framesync_instance_t, p_audio_data: *mut NDIlib_audio_frame_v3_t, sample_rate: ::std::os::raw::c_int, no_channels: ::std::os::raw::c_int, no_samples: ::std::os::raw::c_int);
    fn NDIlib_framesync_free_audio_v2(p_instance: NDIlib_framesync_instance_t, p_audio_data: *mut NDIlib_audio_frame_v3_t);
    fn NDIlib_framesync_audio_queue_depth(p_instance: NDIlib_framesync_instance_t) -> ::std::os::raw::c_int;
    fn NDIlib_framesync_capture_video(p_instance: NDIlib_framesync_instance_t, p_video_data: *mut NDIlib_video_frame_v2_t, field_type: NDIlib_frame_format_type_e);
    fn NDIlib_framesync_free_video(p_instance: NDIlib_framesync_instance_t, p_video_data: *mut NDIlib_video_frame_v2_t);
}

#[cfg(fake_receiver_controls)]
#[path = "fake_receiver_controls.rs"]
mod receiver_controls;

#[cfg(all(not(fake_omit_required), not(fake_objects)))]
stub! {
    fn NDIlib_send_set_failover(p_instance: NDIlib_send_instance_t, p_failover_source: *const NDIlib_source_t);
}

#[cfg(not(fake_objects))]
#[cfg(not(fake_plt_runtime))]
stub! {
    fn NDIlib_recv_create_v3(p_create_settings: *const NDIlib_recv_create_v3_t) -> NDIlib_recv_instance_t;
}

// An explicit PLT jump keeps this fixture interposable even when rustc would
// otherwise bind a call to an exported Rust function within this module.
#[cfg(fake_plt_runtime)]
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_recv_create_v3(
    _p_create_settings: *const NDIlib_recv_create_v3_t,
) -> NDIlib_recv_instance_t {
    core::arch::naked_asm!("xor esi, esi", "jmp NDIlib_recv_create_v4@PLT");
}

#[cfg(not(fake_objects))]
stub! {
    fn NDIlib_recv_destroy(p_instance: NDIlib_recv_instance_t);
    fn NDIlib_send_create(p_create_settings: *const NDIlib_send_create_t) -> NDIlib_send_instance_t;
    fn NDIlib_send_destroy(p_instance: NDIlib_send_instance_t);
    fn NDIlib_send_send_video_async_v2(p_instance: NDIlib_send_instance_t, p_video_data: *const NDIlib_video_frame_v2_t);
}

/// The completion callback the Advanced SDK invokes for an async video frame.
#[cfg(fake_objects)]
type Completion = unsafe extern "C" fn(*mut c_void, *const NDIlib_video_frame_v2_t);

#[cfg(fake_objects)]
mod objects {
    use super::*;

    /// The most frames the fake retains before treating a test as runaway.
    const PENDING_LIMIT: usize = 128;

    /// Keep the caller's descriptor address, then inspect it on a later call.
    /// Tests drop every input Source before these reads, so wrapper owners must
    /// retain both the descriptor itself and all strings it points to.
    #[derive(Default)]
    struct RetainedSource(*const NDIlib_source_t);

    impl RetainedSource {
        unsafe fn read(&self, kind: &str) {
            if self.0.is_null() || std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_none() {
                return;
            }
            let source = unsafe { &*self.0 };
            let name = unsafe { bytes(source.p_ndi_name) };
            let address = unsafe { bytes(source.__bindgen_anon_1.p_url_address) };
            log(&format!("retained-source:{kind}:{name}:{address}"));
        }
    }

    #[derive(Default)]
    struct RetainedMetadata(Vec<*const NDIlib_metadata_frame_t>);

    impl RetainedMetadata {
        unsafe fn read(&self, kind: &str) {
            if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_none() {
                return;
            }
            for pointer in &self.0 {
                let frame = unsafe { &**pointer };
                log(&format!("retained-metadata:{kind}:{}:{}", unsafe { bytes(frame.p_data) }, frame.timecode));
            }
        }
    }

    struct Receiver {
        source: RetainedSource,
        _creation_source: Box<NDIlib_source_t>,
        name: *const c_char,
        metadata: RetainedMetadata,
    }

    impl Receiver {
        unsafe fn read_name(&self) {
            if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_some() {
                log(&format!("retained-receiver-name:{}", unsafe { bytes(self.name) }));
            }
        }
    }

    pub(super) unsafe fn connect_source(instance: NDIlib_recv_instance_t, source: *const NDIlib_source_t) {
        if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_some() {
            let receiver = unsafe { &mut *instance.cast::<Receiver>() };
            unsafe { receiver.source.read("receiver"); receiver.read_name(); receiver.metadata.read("receiver"); };
            receiver.source = RetainedSource(source);
        }
    }

    pub(super) struct Sender {
        pub(super) opaque: *mut c_void,
        pub(super) completion: Option<Completion>,
        pending: Vec<NDIlib_video_frame_v2_t>,
        copied: Option<(NDIlib_video_frame_v2_t, u8)>,
        failover: RetainedSource,
    }

    impl Sender {
        /// Read the previous copy before the native synchronization returns.
        unsafe fn release_copy(&mut self) {
            if let Some((frame, expected)) = self.copied.take() {
                assert_eq!(unsafe { frame.p_data.read_volatile() }, expected);
                log(&format!("sender-copy-released={expected}"));
            }
        }

        /// Report every retained frame as complete, most recent first.
        pub(super) unsafe fn complete(&mut self) {
            unsafe { self.release_copy() };
            if std::env::var_os("GRAFTON_FAKE_VALIDATE_COMPRESSED_LOANS").is_some() {
                for frame in self.pending.drain(..) {
                    let first = unsafe { frame.p_data.read_volatile() };
                    log(&format!("sender-loan-released={first}"));
                }
            }
            let Some(completion) = self.completion else {
                return;
            };
            while let Some(frame) = self.pending.pop() {
                log("sender-completion");
                unsafe { completion(self.opaque, &frame) };
            }
        }
    }

    #[cfg(not(fake_capability_descriptors))]
    export! {
        fn NDIlib_send_send_video_v2(p_instance: NDIlib_send_instance_t, _p_video_data: *const NDIlib_video_frame_v2_t) {
            let sender = unsafe { &mut *p_instance.cast::<Sender>() };
            log("sender-send");
            #[cfg(fake_capture)]
            if std::env::var_os("GRAFTON_FAKE_SEND_GATE").is_some() {
                // A synchronous caller keeps the frame live until we return.
                let frame = unsafe { &*_p_video_data };
                log(&format!("sender-data:{}", frame.p_data as usize));
                wait_at_gate("GRAFTON_FAKE_SEND_GATE");
                log(&format!("sender-pixel:{}", unsafe { frame.p_data.read_volatile() }));
            }
            unsafe { sender.complete() };
        }
    }

    /// A receiver advertiser. It keeps the input-group name of each
    /// registration as the pointer it was given and reads it only when the
    /// registration ends, as an implementation that does not copy the name
    /// would: a name released early is then read after its release.
    struct RecvAdvertiser {
        groups: Vec<(NDIlib_recv_instance_t, *const c_char)>,
    }

    /// A routing source and the descriptor handed out for it.
    struct Router {
        name: CString,
        source: NDIlib_source_t,
        route: RetainedSource,
        refused: RetainedSource,
        metadata: RetainedMetadata,
    }

    /// Allocate a distinct non-null handle of pointer type `T`.
    fn handle<T>() -> *mut T {
        Box::into_raw(Box::new(0u8)).cast()
    }

    /// Release a handle allocated by [`handle`].
    unsafe fn release<T>(instance: *mut T) {
        drop(unsafe { Box::from_raw(instance.cast::<u8>()) });
    }

    /// Whether the test asked the advertisers to remove nothing.
    fn refuses_removal() -> bool {
        std::env::var_os("GRAFTON_FAKE_ADVERTISER_REMOVE").is_some_and(|mode| mode == "refuse")
    }

    export! {
        fn NDIlib_recv_create_v3(_p_create_settings: *const NDIlib_recv_create_v3_t) -> NDIlib_recv_instance_t {
            log("receiver-create");
            #[cfg(fake_capability_descriptors)]
            {
                let settings = unsafe { &*_p_create_settings };
                log(&format!("receiver-settings:{}:{}", settings.color_format, settings.bandwidth));
            }
            let creation_source = Box::new(unsafe { (*_p_create_settings).source_to_connect_to });
            #[cfg(fake_receiver_targets)]
            log_receiver_target("create", &creation_source);
            let source = if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_some()
                && ((!creation_source.p_ndi_name.is_null()
                    && !unsafe { CStr::from_ptr(creation_source.p_ndi_name) }.to_bytes().is_empty())
                    || !unsafe { creation_source.__bindgen_anon_1.p_url_address }.is_null())
            {
                RetainedSource(std::ptr::from_ref(&*creation_source))
            } else {
                RetainedSource::default()
            };
            Box::into_raw(Box::new(Receiver {
                source,
                _creation_source: creation_source,
                name: unsafe { (*_p_create_settings).p_ndi_recv_name },
                metadata: RetainedMetadata::default(),
            })).cast()
        }

        fn NDIlib_recv_destroy(p_instance: NDIlib_recv_instance_t) {
            let receiver = unsafe { Box::from_raw(p_instance.cast::<Receiver>()) };
            unsafe { receiver.source.read("receiver"); receiver.read_name(); receiver.metadata.read("receiver"); };
            log("receiver-destroy");
        }

        fn NDIlib_recv_add_connection_metadata(p_instance: NDIlib_recv_instance_t, p_metadata: *const NDIlib_metadata_frame_t) {
            let receiver = unsafe { &mut *p_instance.cast::<Receiver>() };
            receiver.metadata.0.push(p_metadata);
        }

        fn NDIlib_recv_clear_connection_metadata(p_instance: NDIlib_recv_instance_t) {
            let receiver = unsafe { &mut *p_instance.cast::<Receiver>() };
            unsafe { receiver.metadata.read("receiver") };
            receiver.metadata.0.clear();
        }

        fn NDIlib_send_create(_p_create_settings: *const NDIlib_send_create_t) -> NDIlib_send_instance_t {
            log("sender-create");
            let sender = Box::into_raw(Box::new(Sender {
                opaque: std::ptr::null_mut(),
                completion: None,
                pending: Vec::new(),
                copied: None,
                failover: RetainedSource::default(),
            }))
            .cast();
            #[cfg(fake_tally)]
            super::tally::created(sender);
            sender
        }

        fn NDIlib_send_destroy(p_instance: NDIlib_send_instance_t) {
            let mut sender = unsafe { Box::from_raw(p_instance.cast::<Sender>()) };
            log("sender-destroy-begin");
            unsafe { sender.complete() };
            unsafe { sender.failover.read("failover") };
            #[cfg(fake_tally)]
            super::tally::destroyed(p_instance);
            log("sender-destroy");
        }

        fn NDIlib_send_set_failover(p_instance: NDIlib_send_instance_t, p_failover_source: *const NDIlib_source_t) {
            let sender = unsafe { &mut *p_instance.cast::<Sender>() };
            unsafe { sender.failover.read("failover") };
            if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_some() {
                sender.failover = RetainedSource(p_failover_source);
            }
            log("sender-failover");
        }

        fn NDIlib_send_send_video_async_v2(p_instance: NDIlib_send_instance_t, p_video_data: *const NDIlib_video_frame_v2_t) {
            let sender = unsafe { &mut *p_instance.cast::<Sender>() };
            if p_video_data.is_null() {
                log("sender-flush");
                unsafe { sender.complete() };
                return;
            }
            log("sender-submit");
            if let Some(gate) = std::env::var_os("GRAFTON_FAKE_VIDEO_GATE") {
                let gate = std::path::PathBuf::from(gate);
                std::fs::write(gate.join("entered"), b"").unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                while !gate.join("release").exists() {
                    assert!(std::time::Instant::now() < deadline, "video gate was not released");
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                log("sender-video-released");
            }
            if sender.completion.is_none() && std::env::var_os("GRAFTON_FAKE_VALIDATE_VIDEO_COPY").is_some() {
                unsafe { sender.release_copy() };
                let frame = unsafe { *p_video_data };
                let first = unsafe { frame.p_data.read_volatile() };
                sender.copied = Some((frame, first));
                log(&format!("sender-copy-submitted={first}"));
                log("sender-submit-return");
                return;
            }
            let Some(completion) = sender.completion else {
                if std::env::var_os("GRAFTON_FAKE_VALIDATE_COMPRESSED_LOANS").is_some() {
                    sender.pending.push(unsafe { *p_video_data });
                }
                return;
            };
            let mode = std::env::var("GRAFTON_FAKE_CALLBACK_MODE").unwrap_or_default();
            if mode == "immediate" || mode == "drain" {
                if mode == "drain" {
                    unsafe { sender.complete() };
                }
                log("sender-completion");
                unsafe { completion(sender.opaque, p_video_data) };
                // The submitting call must still own its header and pixels.
                let _first_byte = unsafe { (*p_video_data).p_data.read_volatile() };
                log("sender-submit-return");
            } else {
                assert!(sender.pending.len() < PENDING_LIMIT, "runaway async submissions");
                sender.pending.push(unsafe { *p_video_data });
            }
        }

        fn NDIlib_send_capture(_p_instance: NDIlib_send_instance_t, p_metadata: *mut NDIlib_metadata_frame_t, _timeout_in_ms: u32) -> NDIlib_frame_type_e {
            // Default text is not UTF-8, so capture must free it on rejection.
            // The alternate valid C string deliberately reports a count that
            // excludes the terminator; SDK freeing still gets that exact count.
            let excludes_nul = std::env::var_os("GRAFTON_FAKE_SENDER_METADATA_COUNT").is_some();
            let text = Box::into_raw(Box::new([if excludes_nul { b'x' } else { 0xffu8 }, 0]));
            unsafe {
                (*p_metadata).length = if excludes_nul { 1 } else { 2 };
                (*p_metadata).timecode = 123;
                (*p_metadata).p_data = text.cast();
            }
            log("sender-metadata-capture");
            NDIlib_frame_type_e_NDIlib_frame_type_metadata
        }

        fn NDIlib_send_free_metadata(_p_instance: NDIlib_send_instance_t, p_metadata: *const NDIlib_metadata_frame_t) {
            log("sender-metadata-free");
            log(&format!("sender-metadata-free-count={}", unsafe { (*p_metadata).length }));
            drop(unsafe { Box::from_raw((*p_metadata).p_data.cast::<[u8; 2]>()) });
        }

        fn NDIlib_send_advertiser_create(p_create_settings: *const NDIlib_send_advertiser_create_t) -> NDIlib_send_advertiser_instance_t {
            if !names_a_server!(p_create_settings) {
                return std::ptr::null_mut();
            }
            log("send-advertiser-create");
            handle()
        }

        fn NDIlib_send_advertiser_destroy(p_instance: NDIlib_send_advertiser_instance_t) {
            log("send-advertiser-destroy");
            unsafe { release(p_instance) };
        }

        fn NDIlib_send_advertiser_add_sender(_p_instance: NDIlib_send_advertiser_instance_t, _p_sender: NDIlib_send_instance_t, allow_monitoring: bool) -> bool {
            log(&format!("send-advertiser-add monitoring={allow_monitoring}"));
            !std::env::var_os("GRAFTON_FAKE_ADVERTISER_ADD").is_some_and(|mode| mode == "refuse")
        }

        fn NDIlib_send_advertiser_del_sender(_p_instance: NDIlib_send_advertiser_instance_t, _p_sender: NDIlib_send_instance_t) -> bool {
            if refuses_removal() {
                log("send-advertiser-remove-refused");
                return false;
            }
            log("send-advertiser-remove");
            true
        }

        fn NDIlib_recv_advertiser_create(p_create_settings: *const NDIlib_recv_advertiser_create_t) -> NDIlib_recv_advertiser_instance_t {
            if !names_a_server!(p_create_settings) {
                return std::ptr::null_mut();
            }
            log("recv-advertiser-create");
            Box::into_raw(Box::new(RecvAdvertiser { groups: Vec::new() })).cast()
        }

        fn NDIlib_recv_advertiser_destroy(p_instance: NDIlib_recv_advertiser_instance_t) {
            log("recv-advertiser-destroy");
            let advertiser = unsafe { Box::from_raw(p_instance.cast::<RecvAdvertiser>()) };
            // A refused removal leaves the SDK reading this registration
            // through destruction, including its borrowed input-group name.
            for &(_, group) in &advertiser.groups {
                log(&format!("recv-advertiser-destroy-group {}", unsafe { bytes(group) }));
            }
            drop(advertiser);
        }

        fn NDIlib_recv_advertiser_add_receiver(p_instance: NDIlib_recv_advertiser_instance_t, p_receiver: NDIlib_recv_instance_t, allow_controlling: bool, allow_monitoring: bool, p_input_group_name: *const c_char) -> bool {
            log(&format!("recv-advertiser-add controlling={allow_controlling} monitoring={allow_monitoring}"));
            if std::env::var_os("GRAFTON_FAKE_ADVERTISER_ADD").is_some_and(|mode| mode == "refuse") { return false; }
            let advertiser = unsafe { &mut *p_instance.cast::<RecvAdvertiser>() };
            advertiser.groups.push((p_receiver, p_input_group_name));
            true
        }

        fn NDIlib_recv_advertiser_del_receiver(p_instance: NDIlib_recv_advertiser_instance_t, p_receiver: NDIlib_recv_instance_t) -> bool {
            if refuses_removal() {
                log("recv-advertiser-remove-refused");
                return false;
            }
            let advertiser = unsafe { &mut *p_instance.cast::<RecvAdvertiser>() };
            let Some(index) = advertiser.groups.iter().position(|(receiver, _)| *receiver == p_receiver) else {
                return false;
            };
            let (_, group) = advertiser.groups.swap_remove(index);
            log(&format!("recv-advertiser-remove group={}", unsafe { bytes(group) }));
            true
        }

        fn NDIlib_routing_create(p_create_settings: *const NDIlib_routing_create_t) -> NDIlib_routing_instance_t {
            log("router-create");
            let name = unsafe { CStr::from_ptr((*p_create_settings).p_ndi_name) }.to_owned();
            // The name's heap buffer does not move when the router is boxed.
            let source = NDIlib_source_t {
                p_ndi_name: name.as_ptr(),
                ..unsafe { std::mem::zeroed() }
            };
            Box::into_raw(Box::new(Router {
                name,
                source,
                route: RetainedSource::default(),
                refused: RetainedSource::default(),
                metadata: RetainedMetadata::default(),
            })).cast()
        }

        fn NDIlib_routing_destroy(p_instance: NDIlib_routing_instance_t) {
            let router = unsafe { Box::from_raw(p_instance.cast::<Router>()) };
            unsafe { router.route.read("route") };
            unsafe { router.refused.read("refused-route"); router.metadata.read("router"); };
            log("router-destroy");
        }

        fn NDIlib_routing_change(p_instance: NDIlib_routing_instance_t, p_source: *const NDIlib_source_t) -> bool {
            let name = unsafe { CStr::from_ptr((*p_source).p_ndi_name) };
            log(&format!("router-change {}", name.to_string_lossy()));
            let router = unsafe { &mut *p_instance.cast::<Router>() };
            unsafe { router.metadata.read("router") };
            unsafe { router.route.read("route") };
            unsafe { router.refused.read("refused-route") };
            let refuse = std::env::var_os("GRAFTON_FAKE_ROUTING_CHANGE").is_some_and(|mode| mode == "refuse");
            if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_some() {
                if refuse {
                    router.refused = RetainedSource(p_source);
                } else {
                    router.route = RetainedSource(p_source);
                    router.refused = RetainedSource::default();
                }
            }
            !refuse
        }

        fn NDIlib_routing_clear(p_instance: NDIlib_routing_instance_t) -> bool {
            if std::env::var_os("GRAFTON_FAKE_ROUTING_CLEAR").is_some_and(|mode| mode == "refuse") { return false; }
            let router = unsafe { &mut *p_instance.cast::<Router>() };
            unsafe { router.route.read("route") };
            unsafe { router.refused.read("refused-route") };
            router.route = RetainedSource::default();
            router.refused = RetainedSource::default();
            log("router-clear");
            true
        }

        fn NDIlib_routing_get_no_connections(_p_instance: NDIlib_routing_instance_t, _timeout_in_ms: u32) -> ::std::os::raw::c_int {
            0
        }

        fn NDIlib_routing_get_source_name(p_instance: NDIlib_routing_instance_t) -> *const NDIlib_source_t {
            let router = unsafe { &*p_instance.cast::<Router>() };
            debug_assert_eq!(router.source.p_ndi_name, router.name.as_ptr());
            &router.source
        }
    }
    #[cfg(fake_advanced)]
    #[no_mangle]
    pub unsafe extern "C" fn NDIlib_routing_add_connection_metadata(p_instance: NDIlib_routing_instance_t, p_metadata: *const NDIlib_metadata_frame_t) {
        let router = unsafe { &mut *p_instance.cast::<Router>() };
        router.metadata.0.push(p_metadata);
    }

    #[cfg(fake_advanced)]
    #[no_mangle]
    pub unsafe extern "C" fn NDIlib_routing_clear_connection_metadata(p_instance: NDIlib_routing_instance_t) {
        let router = unsafe { &mut *p_instance.cast::<Router>() };
        unsafe { router.metadata.read("router") };
        router.metadata.0.clear();
    }

}

#[cfg(fake_discovery)]
mod discovery {
    use super::*;
    use std::ptr;

    // What the fixed membership advertises. Text marked malformed is not UTF-8,
    // as a misbehaving peer might send it; the tests know these exact bytes.
    const SENDER_ID: &CStr = c"sender-\xff\xfe";
    const SENDER_NAME: &CStr = c"STUDIO (Caf\xe9)";
    const SENDER_GROUP: &CStr = c"gro\xffup";
    const RECEIVER_ID: &CStr = c"receiver-\xfe\xff";
    const RECEIVER_NAME: &CStr = c"Monitor \xe9";
    const INPUT_ID: &CStr = c"input-\xfd";
    const EVENT_VALUE: &CStr = c"<tally on=\"\xff\"/>";

    fn malformed() -> String {
        std::env::var("GRAFTON_FAKE_DISCOVERY_MALFORMED").unwrap_or_default()
    }

    /// Stable text with its terminator immediately beyond the string bound.
    fn oversized_text() -> *const c_char {
        static TEXT: std::sync::OnceLock<Box<[u8]>> = std::sync::OnceLock::new();
        TEXT.get_or_init(|| {
            let mut text = vec![b'x'; 4 * 1024 * 1024 + 1];
            *text.last_mut().unwrap() = 0;
            text.into_boxed_slice()
        }).as_ptr().cast()
    }

    /// The events most recently handed out, which stay allocated until freed.
    type Batch = Vec<NDIlib_listener_event>;

    /// Model a runtime that borrows subscription identifiers rather than
    /// copying them. Every later listener operation checks the retained text.
    #[derive(Default)]
    struct Subscriptions(std::collections::BTreeMap<Vec<u8>, *const c_char>);

    impl Subscriptions {
        unsafe fn check(&self, listener: &str, operation: &str) {
            for (expected, &pointer) in &self.0 {
                assert_eq!(unsafe { CStr::from_ptr(pointer) }.to_bytes(), expected);
            }
            if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_some() {
                log(&format!("{listener}-retained-{operation} {}", self.0.len()));
            }
        }

        unsafe fn subscribe(&mut self, listener: &str, pointer: *const c_char) {
            if std::env::var_os("GRAFTON_FAKE_RETAIN_SOURCES").is_none() {
                return;
            }
            unsafe { self.check(listener, "subscribe") };
            let bytes = unsafe { CStr::from_ptr(pointer) }.to_bytes().to_vec();
            if let Some(&previous) = self.0.get(&bytes) {
                assert_eq!(previous, pointer, "resubscribing replaced retained storage");
            } else {
                self.0.insert(bytes, pointer);
            }
            log(&format!("{listener}-retained-pointer {}", pointer as usize));
        }

        unsafe fn unsubscribe(&mut self, listener: &str, pointer: *const c_char) {
            unsafe { self.check(listener, "unsubscribe") };
            self.0.remove(unsafe { CStr::from_ptr(pointer) }.to_bytes());
        }
    }

    struct SendListener {
        senders: [NDIlib_sender_t; 2],
        _groups: Box<[*const c_char]>,
        batch: Batch,
        subscriptions: Subscriptions,
    }

    struct RecvListener {
        receivers: [NDIlib_receiver_t; 2],
        _streams: Box<[NDIlib_receiver_type_e]>,
        _commands: Box<[NDIlib_receiver_command_e]>,
        batch: Batch,
        subscriptions: Subscriptions,
    }

    /// Fill `batch` with events and hand it out, or hand out nothing when the
    /// caller does not wait. Events alternate between one from `uuid` and one
    /// with no fields.
    unsafe fn events(
        batch: &mut Batch,
        uuid: &'static CStr,
        p_num_events: *mut u32,
        timeout_in_ms: u32,
    ) -> *const NDIlib_listener_event {
        if std::env::var_os("GRAFTON_FAKE_NULL_EVENT_BATCH").is_some() {
            unsafe { *p_num_events = 1 };
            return ptr::null();
        }
        if timeout_in_ms == 0 {
            return ptr::null();
        }
        let count = std::env::var("GRAFTON_FAKE_EVENT_COUNT").map_or(2, |count| {
            count
                .parse::<u32>()
                .expect("GRAFTON_FAKE_EVENT_COUNT is a count")
        });
        *batch = (0..count)
            .map(|index| {
                if index % 2 == 0 {
                    let mut event = NDIlib_listener_event {
                        p_uuid: uuid.as_ptr(),
                        p_name: c"tally".as_ptr(),
                        p_value: EVENT_VALUE.as_ptr(),
                    };
                    if index == 0 {
                        match malformed().as_str() {
                            "event-id" => event.p_uuid = oversized_text(),
                            "event-name" => event.p_name = oversized_text(),
                            "event-value" => event.p_value = oversized_text(),
                            _ => {}
                        }
                    }
                    event
                } else {
                    NDIlib_listener_event {
                        p_uuid: ptr::null(),
                        p_name: ptr::null(),
                        p_value: ptr::null(),
                    }
                }
            })
            .collect();
        unsafe { *p_num_events = count };
        batch.as_ptr()
    }

    /// Release the batch `p_events` was handed out from.
    unsafe fn free_events(batch: &mut Batch, p_events: *const NDIlib_listener_event) {
        assert_eq!(batch.as_ptr(), p_events, "freed a batch not handed out");
        *batch = Batch::new();
    }

    export! {
        fn NDIlib_send_listener_create(p_create_settings: *const NDIlib_send_listener_create_t) -> NDIlib_send_listener_instance_t {
            if !names_a_server!(p_create_settings) {
                return ptr::null_mut();
            }
            log("send-listener-create");
            let large = std::env::var("GRAFTON_FAKE_DISCOVERY_ARRAY").as_deref() == Ok("groups");
            let mut groups: Box<[_]> = if large {
                vec![c"".as_ptr(); 1_100_000].into_boxed_slice()
            } else {
                Box::new([c"public".as_ptr(), SENDER_GROUP.as_ptr(), ptr::null()])
            };
            let mut senders = [
                NDIlib_sender_t {
                    p_uuid: SENDER_ID.as_ptr(),
                    p_name: SENDER_NAME.as_ptr(),
                    p_metadata: c"<ndi_product/>".as_ptr(),
                    p_address: c"192.0.2.10".as_ptr(),
                    port: 5961,
                    p_groups: groups.as_mut_ptr(),
                    num_groups: if large { groups.len() as u32 } else { 2 },
                    events_subscribed: false,
                },
                NDIlib_sender_t {
                    p_uuid: c"sender-plain".as_ptr(),
                    p_name: c"STUDIO (Camera 2)".as_ptr(),
                    p_metadata: ptr::null(),
                    p_address: ptr::null(),
                    port: -1,
                    p_groups: ptr::null_mut(),
                    num_groups: 0,
                    events_subscribed: true,
                },
            ];
            match malformed().as_str() {
                "sender-id" => senders[1].p_uuid = oversized_text(),
                "sender-name" => senders[1].p_name = oversized_text(),
                "sender-metadata" => senders[1].p_metadata = oversized_text(),
                "sender-address" => senders[1].p_address = oversized_text(),
                "sender-address-utf8" => {
                    senders[1].p_address = c"192.0.2.10\xff".as_ptr();
                    senders[1].port = 5961;
                }
                "sender-replacement-character" => {
                    senders[0].p_name = c"STUDIO (Caf�)".as_ptr();
                }
                "sender-group" => {
                    groups[2] = oversized_text();
                    senders[1].p_groups = unsafe { groups.as_mut_ptr().add(2) };
                    senders[1].num_groups = 1;
                }
                "groups-null" => senders[1].num_groups = 1,
                _ => {}
            }
            Box::into_raw(Box::new(SendListener { senders, _groups: groups, batch: Batch::new(), subscriptions: Subscriptions::default() })).cast()
        }

        fn NDIlib_send_listener_destroy(p_instance: NDIlib_send_listener_instance_t) {
            log("send-listener-destroy");
            let listener = unsafe { Box::from_raw(p_instance.cast::<SendListener>()) };
            unsafe { listener.subscriptions.check("send-listener", "destroy") };
            drop(listener);
        }

        fn NDIlib_send_listener_is_connected(_p_instance: NDIlib_send_listener_instance_t) -> bool {
            true
        }

        fn NDIlib_send_listener_get_server_url(_p_instance: NDIlib_send_listener_instance_t) -> *const c_char {
            c"192.0.2.1:5959".as_ptr()
        }

        fn NDIlib_send_listener_get_senders(p_instance: NDIlib_send_listener_instance_t, p_num_senders: *mut u32) -> *const NDIlib_sender_t {
            let listener = unsafe { &*p_instance.cast::<SendListener>() };
            unsafe { listener.subscriptions.check("send-listener", "snapshot") };
            unsafe { *p_num_senders = listener.senders.len() as u32 };
            if malformed() == "senders-null" { ptr::null() } else { listener.senders.as_ptr() }
        }

        fn NDIlib_send_listener_wait_for_senders(_p_instance: NDIlib_send_listener_instance_t, _timeout_in_ms: u32) -> bool {
            false
        }

        fn NDIlib_send_listener_subscribe_events(p_instance: NDIlib_send_listener_instance_t, p_sender_uuid: *const c_char) {
            log(&format!("send-listener-subscribe {}", unsafe { bytes(p_sender_uuid) }));
            let listener = unsafe { &mut *p_instance.cast::<SendListener>() };
            unsafe { listener.subscriptions.subscribe("send-listener", p_sender_uuid) };
        }

        fn NDIlib_send_listener_unsubscribe_events(p_instance: NDIlib_send_listener_instance_t, p_sender_uuid: *const c_char) {
            log(&format!("send-listener-unsubscribe {}", unsafe { bytes(p_sender_uuid) }));
            let listener = unsafe { &mut *p_instance.cast::<SendListener>() };
            unsafe { listener.subscriptions.unsubscribe("send-listener", p_sender_uuid) };
        }

        fn NDIlib_send_listener_get_events(p_instance: NDIlib_send_listener_instance_t, p_num_events: *mut u32, timeout_in_ms: u32) -> *const NDIlib_send_listener_event {
            log(&format!("send-listener-events {timeout_in_ms}"));
            let listener = unsafe { &mut *p_instance.cast::<SendListener>() };
            unsafe { listener.subscriptions.check("send-listener", "events") };
            unsafe { events(&mut listener.batch, SENDER_ID, p_num_events, timeout_in_ms) }
        }

        fn NDIlib_send_listener_free_events(p_instance: NDIlib_send_listener_instance_t, p_events: *const NDIlib_send_listener_event) {
            log("send-listener-free-events");
            let listener = unsafe { &mut *p_instance.cast::<SendListener>() };
            unsafe { free_events(&mut listener.batch, p_events) };
        }

        fn NDIlib_recv_listener_create(p_create_settings: *const NDIlib_recv_listener_create_t) -> NDIlib_recv_listener_instance_t {
            if !names_a_server!(p_create_settings) {
                return ptr::null_mut();
            }
            log("recv-listener-create");
            let large = std::env::var("GRAFTON_FAKE_DISCOVERY_ARRAY").unwrap_or_default();
            let mut streams: Box<[_]> = if large == "streams" {
                vec![NDIlib_receiver_type_e_NDIlib_receiver_type_video; 1_500_000].into_boxed_slice()
            } else { Box::new([
                NDIlib_receiver_type_e_NDIlib_receiver_type_video,
                NDIlib_receiver_type_e_NDIlib_receiver_type_audio,
                NDIlib_receiver_type_e_NDIlib_receiver_type_none,
            ]) };
            let mut commands: Box<[_]> = if large == "commands" {
                vec![NDIlib_receiver_command_e_NDIlib_receiver_command_connect; 1_500_000].into_boxed_slice()
            } else { Box::new([
                NDIlib_receiver_command_e_NDIlib_receiver_command_connect,
                NDIlib_receiver_command_e_NDIlib_receiver_command_none,
            ]) };
            let mut receivers = [
                NDIlib_receiver_t {
                    p_uuid: RECEIVER_ID.as_ptr(),
                    p_name: RECEIVER_NAME.as_ptr(),
                    p_input_uuid: INPUT_ID.as_ptr(),
                    p_input_name: c"Program".as_ptr(),
                    p_address: c"192.0.2.20".as_ptr(),
                    p_streams: streams.as_mut_ptr(),
                    num_streams: if large == "streams" { streams.len() as u32 } else { 2 },
                    p_commands: commands.as_mut_ptr(),
                    num_commands: if large == "commands" { commands.len() as u32 } else { 1 },
                    events_subscribed: false,
                },
                NDIlib_receiver_t {
                    p_uuid: c"receiver-fixed".as_ptr(),
                    p_name: c"Fixed".as_ptr(),
                    p_input_uuid: ptr::null(),
                    p_input_name: ptr::null(),
                    p_address: ptr::null(),
                    p_streams: ptr::null_mut(),
                    num_streams: 0,
                    p_commands: ptr::null_mut(),
                    num_commands: 0,
                    events_subscribed: false,
                },
            ];
            let malformed = malformed();
            // The baseline fixed receiver refuses control. These variants
            // explicitly grant Connect so an unrelated bad field is the only
            // reason the old snapshot-based request would have refused it.
            if matches!(malformed.as_str(), "receiver-name" | "receiver-input-id"
                | "receiver-input-name" | "receiver-address" | "streams-null") {
                receivers[1].p_commands = commands.as_mut_ptr();
                receivers[1].num_commands = 1;
            }
            match malformed.as_str() {
                "receiver-id" => receivers[1].p_uuid = oversized_text(),
                "receiver-name" => receivers[1].p_name = oversized_text(),
                "receiver-input-id" => receivers[1].p_input_uuid = oversized_text(),
                "receiver-input-name" => receivers[1].p_input_name = oversized_text(),
                "receiver-address" => receivers[1].p_address = oversized_text(),
                "streams-null" => receivers[1].num_streams = 1,
                "commands-null" => receivers[1].num_commands = 1,
                "receiver-copy-budget" => {
                    // Shift the oversized allocation by one byte so its NUL
                    // falls just inside the 4 MiB string bound. These valid
                    // fields together exceed the 16 MiB snapshot copy budget.
                    let text = unsafe { oversized_text().add(1) };
                    receivers[1].p_name = text;
                    receivers[1].p_input_uuid = text;
                    receivers[1].p_input_name = text;
                    receivers[1].p_address = text;
                }
                _ => {}
            }
            Box::into_raw(Box::new(RecvListener { receivers, _streams: streams, _commands: commands, batch: Batch::new(), subscriptions: Subscriptions::default() })).cast()
        }

        fn NDIlib_recv_listener_destroy(p_instance: NDIlib_recv_listener_instance_t) {
            log("recv-listener-destroy");
            let listener = unsafe { Box::from_raw(p_instance.cast::<RecvListener>()) };
            unsafe { listener.subscriptions.check("recv-listener", "destroy") };
            drop(listener);
        }

        fn NDIlib_recv_listener_is_connected(_p_instance: NDIlib_recv_listener_instance_t) -> bool {
            true
        }

        fn NDIlib_recv_listener_get_server_url(_p_instance: NDIlib_recv_listener_instance_t) -> *const c_char {
            c"192.0.2.1:5959".as_ptr()
        }

        fn NDIlib_recv_listener_get_receivers(p_instance: NDIlib_recv_listener_instance_t, p_num_receivers: *mut u32) -> *const NDIlib_receiver_t {
            let listener = unsafe { &*p_instance.cast::<RecvListener>() };
            unsafe { listener.subscriptions.check("recv-listener", "snapshot") };
            unsafe { *p_num_receivers = listener.receivers.len() as u32 };
            if malformed() == "receivers-null" { ptr::null() } else { listener.receivers.as_ptr() }
        }

        fn NDIlib_recv_listener_wait_for_receivers(_p_instance: NDIlib_recv_listener_instance_t, _timeout_in_ms: u32) -> bool {
            false
        }

        fn NDIlib_recv_listener_subscribe_events(p_instance: NDIlib_recv_listener_instance_t, p_receiver_uuid: *const c_char) {
            log(&format!("recv-listener-subscribe {}", unsafe { bytes(p_receiver_uuid) }));
            let listener = unsafe { &mut *p_instance.cast::<RecvListener>() };
            unsafe { listener.subscriptions.subscribe("recv-listener", p_receiver_uuid) };
        }

        fn NDIlib_recv_listener_unsubscribe_events(p_instance: NDIlib_recv_listener_instance_t, p_receiver_uuid: *const c_char) {
            log(&format!("recv-listener-unsubscribe {}", unsafe { bytes(p_receiver_uuid) }));
            let listener = unsafe { &mut *p_instance.cast::<RecvListener>() };
            unsafe { listener.subscriptions.unsubscribe("recv-listener", p_receiver_uuid) };
        }

        fn NDIlib_recv_listener_get_events(p_instance: NDIlib_recv_listener_instance_t, p_num_events: *mut u32, timeout_in_ms: u32) -> *const NDIlib_recv_listener_event {
            log(&format!("recv-listener-events {timeout_in_ms}"));
            let listener = unsafe { &mut *p_instance.cast::<RecvListener>() };
            unsafe { listener.subscriptions.check("recv-listener", "events") };
            unsafe { events(&mut listener.batch, RECEIVER_ID, p_num_events, timeout_in_ms) }
        }

        fn NDIlib_recv_listener_free_events(p_instance: NDIlib_recv_listener_instance_t, p_events: *const NDIlib_recv_listener_event) {
            log("recv-listener-free-events");
            let listener = unsafe { &mut *p_instance.cast::<RecvListener>() };
            unsafe { free_events(&mut listener.batch, p_events) };
        }

        fn NDIlib_recv_listener_send_connect(_p_instance: NDIlib_recv_listener_instance_t, p_receiver_uuid: *const c_char, p_source_name: *const c_char) -> bool {
            log(&format!("recv-listener-connect {} {}", unsafe { bytes(p_receiver_uuid) }, unsafe { bytes(p_source_name) }));
            !std::env::var_os("GRAFTON_FAKE_LISTENER_CONNECT").is_some_and(|mode| mode == "refuse")
        }
    }
}

// The Advanced SDK entry points are declared in headers that are not vendored,
// so these definitions state the SDK's signatures themselves.

#[cfg(all(fake_objects, any(fake_advanced, fake_receiver_v4)))]
use objects::NDIlib_recv_create_v3;
#[cfg(all(fake_objects, fake_advanced))]
use objects::NDIlib_send_create;

#[cfg(all(any(fake_advanced, fake_receiver_v4), not(fake_plt_runtime)))]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_recv_create_v4(
    p_create_settings: *const NDIlib_recv_create_v3_t,
    _p_config_data: *const c_char,
) -> NDIlib_recv_instance_t {
    #[cfg(fake_config_lending)]
    log_configuration("receiver", _p_config_data);
    unsafe { NDIlib_recv_create_v3(p_create_settings) }
}

#[cfg(fake_plt_runtime)]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_recv_create_v4(
    _p_create_settings: *const NDIlib_recv_create_v3_t,
    _p_config_data: *const c_char,
) -> NDIlib_recv_instance_t {
    static INSTANCE: u8 = 0;
    std::ptr::addr_of!(INSTANCE).cast_mut().cast()
}

#[cfg(fake_advanced)]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_send_create_v2(
    p_create_settings: *const NDIlib_send_create_t,
    _p_config_data: *const c_char,
) -> NDIlib_send_instance_t {
    #[cfg(fake_config_lending)]
    log_configuration("sender", _p_config_data);
    unsafe { NDIlib_send_create(p_create_settings) }
}

#[cfg(all(fake_advanced, fake_objects))]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_send_set_video_async_completion(
    p_instance: NDIlib_send_instance_t,
    p_opaque: *mut c_void,
    p_deallocator: Option<Completion>,
) {
    let sender = unsafe { &mut *p_instance.cast::<objects::Sender>() };
    sender.opaque = p_opaque;
    sender.completion = p_deallocator;
}

#[cfg(all(fake_advanced, fake_objects, not(fake_omit_scatter)))]
#[repr(C)]
pub struct FrameScatter {
    pointers: *const *const u8,
    sizes: *const i32,
}

#[cfg(all(fake_advanced, fake_objects, not(fake_omit_scatter)))]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_send_send_video_scatter_async(
    instance: NDIlib_send_instance_t,
    frame: *const NDIlib_video_frame_v2_t,
    scatter: *const FrameScatter,
) {
    log("sender-scatter-submit");
    let mut descriptor = unsafe { *frame };
    let scatter = unsafe { &*scatter };
    assert_eq!(descriptor.p_data.cast_const(), unsafe { *scatter.pointers });
    assert_eq!(unsafe { descriptor.__bindgen_anon_1.data_size_in_bytes }, unsafe { *scatter.sizes });
    if std::env::var_os("GRAFTON_FAKE_SCATTER_KEY").is_some() {
        descriptor.p_data = descriptor.p_data.wrapping_add(1);
    }
    unsafe { objects::NDIlib_send_send_video_async_v2(instance, &descriptor) };
}

#[cfg(all(fake_advanced, fake_objects, not(fake_omit_scatter)))]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_send_send_video_scatter(
    instance: NDIlib_send_instance_t,
    _frame: *const NDIlib_video_frame_v2_t,
    _scatter: *const FrameScatter,
) {
    let sender = unsafe { &mut *instance.cast::<objects::Sender>() };
    log("sender-scatter-send");
    unsafe { sender.complete() };
}

#[cfg(all(fake_advanced, fake_objects, not(fake_omit_scatter)))]
#[no_mangle]
pub unsafe extern "C" fn NDIlib_send_send_audio_scatter(
    _instance: NDIlib_send_instance_t,
    _frame: *const NDIlib_audio_frame_v3_t,
    _scatter: *const FrameScatter,
) {}

/// Export the Advanced entry points that create an object from its settings
/// and a configuration. Each logs its call; `fake_configured_success` delegates
/// to the plain object constructor, while other variants create nothing.
#[cfg(fake_configured_creation)]
macro_rules! configured_creation {
    ($($name:ident($Settings:ty) -> $Instance:ty = $plain:path;)+) => {$(
        #[no_mangle]
        pub unsafe extern "C" fn $name(
            _p_create_settings: *const $Settings,
            _p_config_data: *const c_char,
        ) -> $Instance {
            log(stringify!($name));
            #[cfg(fake_config_lending)]
            log_configuration(stringify!($name), _p_config_data);
            #[cfg(fake_configured_success)]
            { unsafe { $plain(_p_create_settings) } }
            #[cfg(not(fake_configured_success))]
            { std::ptr::null_mut() }
        }
    )+};
}

#[cfg(fake_configured_creation)]
configured_creation! {
    NDIlib_routing_create_v2(NDIlib_routing_create_t) -> NDIlib_routing_instance_t = objects::NDIlib_routing_create;
    NDIlib_send_advertiser_create_ex(NDIlib_send_advertiser_create_t) -> NDIlib_send_advertiser_instance_t = objects::NDIlib_send_advertiser_create;
    NDIlib_recv_advertiser_create_ex(NDIlib_recv_advertiser_create_t) -> NDIlib_recv_advertiser_instance_t = objects::NDIlib_recv_advertiser_create;
    NDIlib_send_listener_create_ex(NDIlib_send_listener_create_t) -> NDIlib_send_listener_instance_t = discovery::NDIlib_send_listener_create;
    NDIlib_recv_listener_create_ex(NDIlib_recv_listener_create_t) -> NDIlib_recv_listener_instance_t = discovery::NDIlib_recv_listener_create;
}

#[cfg(not(fake_finder))]
stub! {
    fn NDIlib_find_create_v2(p_create_settings: *const NDIlib_find_create_t) -> NDIlib_find_instance_t;
    fn NDIlib_find_destroy(p_instance: NDIlib_find_instance_t);
    fn NDIlib_find_get_current_sources(p_instance: NDIlib_find_instance_t, p_no_sources: *mut u32) -> *const NDIlib_source_t;
    fn NDIlib_find_wait_for_sources(p_instance: NDIlib_find_instance_t, timeout_in_ms: u32) -> bool;
}

#[cfg(fake_finder)]
#[path = "fake_finder.rs"]
mod finder;

#[cfg(fake_changes)]
#[path = "fake_changes.rs"]
mod changes;

#[cfg(fake_tally)]
#[path = "fake_tally.rs"]
mod tally;

#[cfg(fake_capability_descriptors)]
#[path = "fake_capability_descriptors.rs"]
mod capability_descriptors;
