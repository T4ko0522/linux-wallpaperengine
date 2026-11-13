//! Retained native bridge; only the process-main AudioRuntime touches devices.
use legacy_scene::raw;
use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use wallpaperengine_media::audio_runtime::{AudioClient, ManagedAudioDevice};

pub(super) struct Bridge(Arc<Context>);
struct Context {
    client: AudioClient,
    ready: Arc<AtomicBool>,
}
impl Bridge {
    pub(super) fn new(client: AudioClient) -> Self {
        Self(Arc::new(Context {
            client,
            ready: Arc::new(AtomicBool::new(false)),
        }))
    }
    pub(super) fn ready(&self) -> bool {
        self.0.ready.load(Ordering::Acquire)
    }
    pub(super) fn raw(&self) -> raw::AudioBridge {
        raw::AudioBridge {
            struct_size: std::mem::size_of::<raw::AudioBridge>() as u32,
            abi_version: raw::AUDIO_BRIDGE_VERSION,
            context: Arc::as_ptr(&self.0).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            open_paused: Some(open),
            start: Some(start),
            close_and_quiesce: Some(close),
        }
    }
}
// extern C functions abort on unwind. Native guarantees valid retained context,
// unique device ownership, no reentry and close before its callback data is freed.
unsafe extern "C" fn retain(context: *mut c_void) {
    unsafe { Arc::increment_strong_count(context.cast::<Context>()) };
}
unsafe extern "C" fn release(context: *mut c_void) {
    unsafe { Arc::decrement_strong_count(context.cast::<Context>()) };
}

struct CallbackData {
    callback: raw::AudioCallback,
    userdata: *mut c_void,
    ready: Arc<AtomicBool>,
}

unsafe extern "C" fn observe_callback(userdata: *mut c_void, output: *mut f32, frames: u32) {
    // The wrapper is immutable and remains allocated through device close.
    let data = unsafe { &*userdata.cast::<CallbackData>() };
    unsafe { (data.callback)(data.userdata, output, frames) };
    if frames != 0 && !data.ready.load(Ordering::Relaxed) {
        data.ready.store(true, Ordering::Release);
    }
}

struct Device {
    token: ManagedAudioDevice,
    callback: *mut CallbackData,
}
fn spec() -> raw::AudioSpec {
    raw::AudioSpec {
        struct_size: std::mem::size_of::<raw::AudioSpec>() as u32,
        format: raw::AUDIO_F32_NATIVE,
        sample_rate: 48_000,
        channels: 2,
        frames: 512,
    }
}
unsafe extern "C" fn open(
    context: *mut c_void,
    requested: *const raw::AudioSpec,
    callback: Option<raw::AudioCallback>,
    userdata: *mut c_void,
    device: *mut *mut c_void,
    obtained: *mut raw::AudioSpec,
) -> i32 {
    if !device.is_null() {
        unsafe { device.write(std::ptr::null_mut()) };
    }
    if !obtained.is_null() {
        unsafe { obtained.write(std::mem::zeroed()) };
    }
    if context.is_null() || requested.is_null() || device.is_null() || obtained.is_null() {
        return 1;
    }
    let requested = unsafe { &*requested };
    let fixed = spec();
    if requested.struct_size != fixed.struct_size
        || requested.format != fixed.format
        || requested.sample_rate != fixed.sample_rate
        || requested.channels != fixed.channels
        || requested.frames != fixed.frames
    {
        return 1;
    }
    let Some(callback) = callback else { return 1 };
    let context = unsafe { &*context.cast::<Context>() };
    let data = Box::into_raw(Box::new(CallbackData {
        callback,
        userdata,
        ready: context.ready.clone(),
    }));
    // AudioRuntime bounds callbacks to 512 frames, including larger SDL buffers.
    // The immutable Box remains reachable through a raw pointer. Native retains
    // its own userdata until this token's acknowledged close.
    match unsafe { context.client.open_paused(observe_callback, data.cast()) } {
        Ok(token) => {
            let owned = Device {
                token,
                callback: data,
            };
            unsafe {
                obtained.write(fixed);
                device.write(Box::into_raw(Box::new(owned)).cast());
            }
            0
        }
        Err(_) => {
            // An unsuccessful open has already detached callback storage.
            unsafe { drop(Box::from_raw(data)) };
            1
        }
    }
}
unsafe extern "C" fn start(_: *mut c_void, device: *mut c_void) -> i32 {
    if device.is_null() {
        return 1;
    }
    // Failure retains the device; native must still close it.
    i32::from(unsafe { (&mut *device.cast::<Device>()).token.start() }.is_err())
}
unsafe extern "C" fn close(_: *mut c_void, device: *mut c_void) -> i32 {
    if device.is_null() {
        std::process::abort();
    }
    let Device { token, callback } = unsafe { *Box::from_raw(device.cast::<Device>()) };
    match token.close_and_quiesce() {
        Ok(()) => {
            unsafe { drop(Box::from_raw(callback)) };
            0
        }
        // Never return a false quiescence acknowledgment or release userdata.
        Err(_token) => std::process::abort(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn readiness_follows_this_scenes_callback_return() {
        struct Probe {
            entered: AtomicBool,
            release: AtomicBool,
        }

        unsafe extern "C" fn gated(userdata: *mut c_void, _: *mut f32, _: u32) {
            let probe = unsafe { &*userdata.cast::<Probe>() };
            probe.entered.store(true, Ordering::Release);
            while !probe.release.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
        }

        let probe = Arc::new(Probe {
            entered: AtomicBool::new(false),
            release: AtomicBool::new(false),
        });
        let ready = Arc::new(AtomicBool::new(false));
        let callback = {
            let probe = probe.clone();
            let ready = ready.clone();
            std::thread::spawn(move || {
                let data = CallbackData {
                    callback: gated,
                    userdata: Arc::as_ptr(&probe).cast_mut().cast(),
                    ready,
                };
                let mut buffer = [0.0; 2];
                unsafe {
                    observe_callback((&raw const data).cast_mut().cast(), buffer.as_mut_ptr(), 1);
                }
            })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !probe.entered.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        let entered = probe.entered.load(Ordering::Acquire);
        let published_while_in_callback = ready.load(Ordering::Acquire);
        probe.release.store(true, Ordering::Release);
        callback.join().unwrap();
        assert!(entered);
        assert!(!published_while_in_callback);
        assert!(ready.load(Ordering::Acquire));
    }
}
