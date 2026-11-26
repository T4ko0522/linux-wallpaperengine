//! Thread-affine native MPRIS monitor. D-Bus requests run on its worker.
use crate::{Frame, Text, raw::StringSlice};
use std::{ffi::c_void, mem::MaybeUninit, ptr::NonNull, rc::Rc, slice, str};

#[derive(Debug, Default, PartialEq)]
pub struct Snapshot {
    pub available: bool,
    pub playback_state: u32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: String,
    pub track_id: String,
    pub duration_us: f64,
    pub position_us: f64,
}

impl Snapshot {
    pub fn apply_to<'a>(&'a self, frame: &mut Frame<'a>) {
        frame.media_available = self.available;
        frame.playback_state = self.playback_state;
        frame.title = Text::new(&self.title).unwrap_or_default();
        frame.artist = Text::new(&self.artist).unwrap_or_default();
        frame.album = Text::new(&self.album).unwrap_or_default();
        frame.artwork_url = Text::new(&self.artwork_url).unwrap_or_default();
        frame.track_id = Text::new(&self.track_id).unwrap_or_default();
        frame.duration = self.duration_us;
        frame.position = self.position_us;
    }
}

#[repr(C)]
struct RawSnapshot {
    available: u32,
    playback_state: u32,
    title: StringSlice,
    artist: StringSlice,
    album: StringSlice,
    artwork_url: StringSlice,
    track_id: StringSlice,
    duration_us: f64,
    position_us: f64,
}

unsafe extern "C" {
    fn lwe_media_monitor_create() -> *mut c_void;
    fn lwe_media_monitor_poll(monitor: *mut c_void, out: *mut RawSnapshot) -> i32;
    fn lwe_media_monitor_destroy(monitor: *mut c_void);
    fn lwe_audio_activity_create() -> *mut c_void;
    fn lwe_audio_activity_playing(activity: *const c_void) -> u32;
    fn lwe_audio_activity_destroy(activity: *mut c_void);
}

pub struct AudioActivity(NonNull<c_void>);

impl AudioActivity {
    pub fn new() -> Option<Self> {
        NonNull::new(unsafe { lwe_audio_activity_create() }).map(Self)
    }

    pub fn playing(&self) -> bool {
        unsafe { lwe_audio_activity_playing(self.0.as_ptr()) != 0 }
    }
}

impl Drop for AudioActivity {
    fn drop(&mut self) {
        unsafe { lwe_audio_activity_destroy(self.0.as_ptr()) }
    }
}

pub struct Monitor(NonNull<c_void>);

impl Monitor {
    pub fn new() -> Option<Self> {
        NonNull::new(unsafe { lwe_media_monitor_create() }).map(Self)
    }

    pub fn poll(&mut self) -> Option<Snapshot> {
        let mut raw = MaybeUninit::<RawSnapshot>::uninit();
        if unsafe { lwe_media_monitor_poll(self.0.as_ptr(), raw.as_mut_ptr()) } != 1 {
            return None;
        }
        let raw = unsafe { raw.assume_init() };
        // The native snapshot's strings are borrowed until the next poll or
        // destroy. Copy all validated fields before returning to the caller.
        let copy = |field: StringSlice| {
            if field.data.is_null() || field.size > 1024 * 1024 {
                return String::new();
            }
            let bytes = unsafe { slice::from_raw_parts(field.data.cast::<u8>(), field.size) };
            str::from_utf8(bytes).unwrap_or_default().to_owned()
        };
        Some(Snapshot {
            available: raw.available != 0,
            playback_state: raw.playback_state,
            title: copy(raw.title),
            artist: copy(raw.artist),
            album: copy(raw.album),
            artwork_url: copy(raw.artwork_url),
            track_id: copy(raw.track_id),
            duration_us: raw.duration_us,
            position_us: raw.position_us,
        })
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        unsafe { lwe_media_monitor_destroy(self.0.as_ptr()) }
    }
}

#[derive(Default)]
pub struct SharedMonitor {
    started: bool,
    source: Option<Monitor>,
    current: Rc<Snapshot>,
}

impl SharedMonitor {
    pub fn sample(&mut self) -> Rc<Snapshot> {
        if !self.started {
            self.started = true;
            self.source = Monitor::new();
            if self.source.is_none() {
                eprintln!("MPRIS unavailable: could not start the monitor");
            }
        }
        if let Some(snapshot) = self.source.as_mut().and_then(Monitor::poll) {
            self.current = Rc::new(snapshot);
        }
        self.current.clone()
    }
}
