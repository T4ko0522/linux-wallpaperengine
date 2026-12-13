use crate::{mpv::mpv_err, *};

use std::ffi::{CString, c_void};
use std::os::raw as ctype;
use std::slice;

/// An `Event`'s ID.
pub use libmpv2_sys::mpv_event_id as EventId;

pub mod mpv_event_id {
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_AUDIO_RECONFIG as AudioReconfig;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_CLIENT_MESSAGE as ClientMessage;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_COMMAND_REPLY as CommandReply;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_END_FILE as EndFile;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_FILE_LOADED as FileLoaded;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_GET_PROPERTY_REPLY as GetPropertyReply;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_HOOK as Hook;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_LOG_MESSAGE as LogMessage;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_NONE as None;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_PLAYBACK_RESTART as PlaybackRestart;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_PROPERTY_CHANGE as PropertyChange;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_QUEUE_OVERFLOW as QueueOverflow;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_SEEK as Seek;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_SET_PROPERTY_REPLY as SetPropertyReply;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_SHUTDOWN as Shutdown;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_START_FILE as StartFile;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_TICK as Tick;
    pub use libmpv2_sys::mpv_event_id_MPV_EVENT_VIDEO_RECONFIG as VideoReconfig;
}

#[derive(Debug)]
/// Data that is returned by both `GetPropertyReply` and `PropertyChange` events.
pub enum PropertyData {
    Str(String),
    OsdStr(String),
    Flag(bool),
    Int64(i64),
    Double(ctype::c_double),
    None,
}

impl PropertyData {
    // SAFETY: meant to extract the data from an event property. See `mpv_event_property` in
    // `client.h`
    unsafe fn from_raw(format: MpvFormat, ptr: *mut ctype::c_void) -> Result<PropertyData> {
        // This happens if the property is not available. For example,
        // if you reached EndFile while observing a property.
        if format == mpv_format::None {
            return Ok(PropertyData::None);
        }
        assert!(!ptr.is_null());

        unsafe {
            match format {
                mpv_format::Flag => Ok(PropertyData::Flag(*(ptr as *mut ctype::c_int) != 0)),
                mpv_format::String => {
                    let char_ptr = *(ptr as *mut *mut ctype::c_char);
                    Ok(PropertyData::Str(mpv_cstr_to_str!(char_ptr)?.to_owned()))
                }
                mpv_format::OsdString => {
                    let char_ptr = *(ptr as *mut *mut ctype::c_char);
                    Ok(PropertyData::OsdStr(mpv_cstr_to_str!(char_ptr)?.to_owned()))
                }
                mpv_format::Double => Ok(PropertyData::Double(*(ptr as *mut f64))),
                mpv_format::Int64 => Ok(PropertyData::Int64(*(ptr as *mut i64))),
                _ => unimplemented!(),
            }
        }
    }
}

#[derive(Debug)]
pub enum Event {
    /// Received when the player is shutting down
    Shutdown,
    /// *Has not been tested*, received when explicitly asked to MPV
    LogMessage {
        prefix: String,
        level: String,
        text: String,
        log_level: LogLevel,
    },
    /// Received when using get_property_async
    GetPropertyReply {
        name: String,
        result: PropertyData,
        reply_userdata: u64,
    },
    /// Received when using set_property_async
    SetPropertyReply(u64),
    /// Received when using command_async
    CommandReply(u64),
    /// Event received when a new file is playing
    StartFile,
    /// Event received when the file being played currently has stopped, for an error or not
    EndFile(EndFileReason),
    /// Event received when a file has been *loaded*, but has not been started
    FileLoaded,
    ClientMessage(Vec<String>),
    VideoReconfig,
    AudioReconfig,
    /// The player changed current position
    Seek,
    PlaybackRestart,
    /// Received when used with observe_property
    PropertyChange {
        name: String,
        change: PropertyData,
        reply_userdata: u64,
    },
    /// Received when the Event Queue is full
    QueueOverflow,
    /// A deprecated event
    Deprecated(EventId),
}

unsafe extern "C" fn wu_wrapper<F: Fn() + Send + 'static>(ctx: *mut c_void) {
    if !ctx.is_null() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unsafe { (*(ctx.cast::<F>()))() };
        }));
    }
}

impl Mpv {
    /// Enable an event.
    pub fn enable_event(&self, ev: events::EventId) -> Result<()> {
        mpv_err((), unsafe {
            libmpv2_sys::mpv_request_event(self.ctx.as_ptr(), ev, 1)
        })
    }

    /// Enable all, except deprecated, events.
    pub fn enable_all_events(&self) -> Result<()> {
        for i in (2..9).chain(16..19).chain(20..23).chain(24..26) {
            self.enable_event(i)?;
        }
        Ok(())
    }

    /// Disable an event.
    pub fn disable_event(&self, ev: events::EventId) -> Result<()> {
        mpv_err((), unsafe {
            libmpv2_sys::mpv_request_event(self.ctx.as_ptr(), ev, 0)
        })
    }

    /// Disable all deprecated events.
    pub fn disable_deprecated_events(&self) -> Result<()> {
        self.disable_event(libmpv2_sys::mpv_event_id_MPV_EVENT_IDLE)?;
        self.disable_event(libmpv2_sys::mpv_event_id_MPV_EVENT_TICK)?;
        Ok(())
    }

    /// Disable all events.
    pub fn disable_all_events(&self) -> Result<()> {
        for i in 2..26 {
            self.disable_event(i as _)?;
        }
        Ok(())
    }

    /// Observe `name` property for changes. `id` can be used to unobserve this (or many) properties
    /// again.
    pub fn observe_property(&self, name: &str, format: Format, id: u64) -> Result<()> {
        let name = CString::new(name)?;
        mpv_err((), unsafe {
            libmpv2_sys::mpv_observe_property(
                self.ctx.as_ptr(),
                id,
                name.as_ptr(),
                format.as_mpv_format() as _,
            )
        })
    }

    /// Unobserve any property associated with `id`.
    pub fn unobserve_property(&self, id: u64) -> Result<()> {
        mpv_err((), unsafe {
            libmpv2_sys::mpv_unobserve_property(self.ctx.as_ptr(), id)
        })
    }

    /// Wait for `timeout` seconds for an `Event`. Passing `0` as `timeout` will poll.
    /// For more information, as always, see the mpv-sys docs of `mpv_wait_event`.
    ///
    /// Returned events own their data and remain valid across subsequent waits.
    /// Calls on the same handle are serialized through copying the event data.
    ///
    /// Returns `Some(Err(...))` if there was invalid utf-8, or if either an
    /// `MPV_EVENT_GET_PROPERTY_REPLY`, `MPV_EVENT_SET_PROPERTY_REPLY`, `MPV_EVENT_COMMAND_REPLY`,
    /// or `MPV_EVENT_PROPERTY_CHANGE` event failed, or if `MPV_EVENT_END_FILE` reported an error.
    pub fn wait_event(&self, timeout: f64) -> Option<Result<Event>> {
        // Event storage belongs to this handle until its next wait. Copy all
        // borrowed data while holding the per-handle lock.
        let _lock = self.event_lock.lock().unwrap_or_else(|e| e.into_inner());
        let event = unsafe { *libmpv2_sys::mpv_wait_event(self.ctx.as_ptr(), timeout) };
        if event.event_id != mpv_event_id::None {
            if let Err(e) = mpv_err((), event.error) {
                return Some(Err(e));
            }
        }

        match event.event_id {
            mpv_event_id::None => None,
            mpv_event_id::Shutdown => Some(Ok(Event::Shutdown)),
            mpv_event_id::LogMessage => {
                let log_message =
                    unsafe { *(event.data as *mut libmpv2_sys::mpv_event_log_message) };

                let prefix = unsafe { mpv_cstr_to_str!(log_message.prefix) };
                Some(prefix.and_then(|prefix| {
                    Ok(Event::LogMessage {
                        prefix: prefix.to_owned(),
                        level: unsafe { mpv_cstr_to_str!(log_message.level)?.to_owned() },
                        text: unsafe { mpv_cstr_to_str!(log_message.text)?.to_owned() },
                        log_level: log_message.log_level,
                    })
                }))
            }
            mpv_event_id::GetPropertyReply => {
                let property = unsafe { *(event.data as *mut libmpv2_sys::mpv_event_property) };

                let name = unsafe { mpv_cstr_to_str!(property.name) };
                Some(name.and_then(|name| {
                    // SAFETY: safe because we are passing format + data from an mpv_event_property
                    let result = unsafe { PropertyData::from_raw(property.format, property.data) }?;

                    Ok(Event::GetPropertyReply {
                        name: name.to_owned(),
                        result,
                        reply_userdata: event.reply_userdata,
                    })
                }))
            }
            mpv_event_id::SetPropertyReply => Some(mpv_err(
                Event::SetPropertyReply(event.reply_userdata),
                event.error,
            )),
            mpv_event_id::CommandReply => Some(mpv_err(
                Event::CommandReply(event.reply_userdata),
                event.error,
            )),
            mpv_event_id::StartFile => Some(Ok(Event::StartFile)),
            mpv_event_id::EndFile => {
                let end_file = unsafe { *(event.data as *mut libmpv2_sys::mpv_event_end_file) };

                if let Err(e) = mpv_err((), end_file.error) {
                    Some(Err(e))
                } else {
                    Some(Ok(Event::EndFile(end_file.reason as _)))
                }
            }
            mpv_event_id::FileLoaded => Some(Ok(Event::FileLoaded)),
            mpv_event_id::ClientMessage => {
                let client_message =
                    unsafe { *(event.data as *mut libmpv2_sys::mpv_event_client_message) };
                let messages = unsafe {
                    slice::from_raw_parts(client_message.args, client_message.num_args as _)
                };
                Some(messages.iter()
                    .map(|msg| unsafe { mpv_cstr_to_str!(*msg) }.map(str::to_owned))
                    .collect::<Result<Vec<_>>>()
                    .map(Event::ClientMessage))
            }
            mpv_event_id::VideoReconfig => Some(Ok(Event::VideoReconfig)),
            mpv_event_id::AudioReconfig => Some(Ok(Event::AudioReconfig)),
            mpv_event_id::Seek => Some(Ok(Event::Seek)),
            mpv_event_id::PlaybackRestart => Some(Ok(Event::PlaybackRestart)),
            mpv_event_id::PropertyChange => {
                let property = unsafe { *(event.data as *mut libmpv2_sys::mpv_event_property) };

                let name = unsafe { mpv_cstr_to_str!(property.name) };
                Some(name.and_then(|name| {
                    // SAFETY: safe because we are passing format + data from an mpv_event_property
                    let change = unsafe { PropertyData::from_raw(property.format, property.data) }?;

                    Ok(Event::PropertyChange {
                        name: name.to_owned(),
                        change,
                        reply_userdata: event.reply_userdata,
                    })
                }))
            }
            mpv_event_id::QueueOverflow => Some(Ok(Event::QueueOverflow)),
            _ => Some(Ok(Event::Deprecated(event.event_id))),
        }
    }

    /// Set a custom function that should be called when there are new events.
    /// Use this if blocking in [wait_event](#method.wait_event) to wait for new
    /// events is not feasible.
    ///
    /// Keep in mind that the callback will be called from foreign threads. You
    /// must not make any assumptions of the environment, and you must return as
    /// soon as possible (i.e. no long blocking waits). Exiting the callback
    /// through any other means than a normal return is forbidden
    /// (no throwing exceptions, no `longjmp()` calls). You must not change any
    /// local thread state (such as the C floating point environment).
    ///
    /// You are not allowed to call any client API functions inside of the
    /// callback. In particular, you should not do any processing in the
    /// callback, but wake up another thread that does all the work. The
    /// callback is meant strictly for notification only, and is called from
    /// arbitrary core parts of the player, that make no considerations for
    /// reentrant API use or allowing the callee to spend a lot of time doing
    /// other things. Keep in mind that it’s also possible that the callback is
    /// called from a thread while a mpv API function is called
    /// (i.e. it can be reentrant).
    ///
    /// In general, the client API expects you to call
    /// [wait_event](#method.wait_event) to receive notifications, and the
    /// wakeup callback is merely a helper utility to make this easier in
    /// certain situations. Note that it’s possible that there’s only one wakeup
    /// callback invocation for multiple events. You should call
    /// [wait_event](#method.wait_event) with no timeout until `None` is
    /// returned, at which point the event queue is empty.
    ///
    /// If you actually want to do processing in a callback, spawn a thread that
    /// does nothing but call [wait_event](#method.wait_event) in a loop and
    /// dispatches the result to a callback.
    ///
    /// Only one wakeup callback can be set.
    pub fn set_wakeup_callback<F: Fn() + Send + Sync + 'static>(&mut self, callback: F) {
        let raw_callback = Box::into_raw(Box::new(callback));

        // This has to be called before the cleanup so mpv does not try to call
        // the old callback after cleanup
        unsafe {
            libmpv2_sys::mpv_set_wakeup_callback(
                self.ctx.as_ptr(),
                Some(wu_wrapper::<F>),
                raw_callback as *mut c_void,
            );
        }

        if let Some(old_callback_cleanup) =
            self.wakeup_callback_cleanup.replace(Box::new(move || {
                drop(unsafe { Box::from_raw(raw_callback) });
            }) as Box<dyn FnOnce()>)
        {
            old_callback_cleanup();
        }
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    #[test]
    fn flags_read_the_whole_c_integer() {
        for value in [0 as ctype::c_int, 1, 256, -256] {
            let mut value = value;
            let property = unsafe {
                PropertyData::from_raw(mpv_format::Flag, (&mut value as *mut ctype::c_int).cast())
            }
            .unwrap();
            assert!(matches!(property, PropertyData::Flag(flag) if flag == (value != 0)));
        }
    }
    #[test]
    fn property_strings_are_copied_before_native_storage_changes() {
        for format in [mpv_format::String, mpv_format::OsdString] {
            let mut bytes = *b"before\0";
            let mut address = bytes.as_mut_ptr().cast::<ctype::c_char>();
            let property = unsafe {
                PropertyData::from_raw(format, (&mut address as *mut *mut ctype::c_char).cast())
            }
            .unwrap();
            bytes[..6].copy_from_slice(b"after!");
            match property {
                PropertyData::Str(value) | PropertyData::OsdStr(value) => {
                    assert_eq!(value, "before")
                }
                other => panic!("unexpected property {other:?}"),
            }
        }
    }

    fn next_property(mpv: &Mpv) -> Event {
        for _ in 0..100 {
            if let Some(Ok(event @ Event::GetPropertyReply { .. })) = mpv.wait_event(0.01) {
                return event;
            }
        }
        panic!("property reply did not arrive");
    }

    #[test]
    fn events_outlive_the_next_wait_and_their_handle() {
        let mpv = Mpv::new().unwrap();
        mpv.get_property_async(1, "mpv-version", Format::String)
            .unwrap();
        let first = next_property(&mpv);
        mpv.get_property_async(2, "pause", Format::Flag).unwrap();
        let second = next_property(&mpv);
        drop(mpv);
        assert!(
            matches!(first, Event::GetPropertyReply { name, result: PropertyData::Str(text), reply_userdata: 1 }
            if name == "mpv-version" && text.starts_with("mpv "))
        );
        assert!(
            matches!(second, Event::GetPropertyReply { name, result: PropertyData::Flag(false), reply_userdata: 2 }
            if name == "pause")
        );
    }

    #[test]
    fn concurrent_waits_preserve_each_reply_on_one_handle() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let mpv = Arc::new(Mpv::new().unwrap());
        for id in 0..32 {
            mpv.get_property_async(id, "mpv-version", Format::String)
                .unwrap();
        }
        let received = Arc::new(AtomicUsize::new(0));
        let events = std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for _ in 0..4 {
                let mpv = Arc::clone(&mpv);
                let received = Arc::clone(&received);
                workers.push(scope.spawn(move || {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                    let mut events = Vec::new();
                    while received.load(Ordering::SeqCst) < 32 {
                        assert!(std::time::Instant::now() < deadline);
                        if let Some(Ok(event @ Event::GetPropertyReply { .. })) =
                            mpv.wait_event(0.01)
                        {
                            events.push(event);
                            received.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    events
                }));
            }
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mut ids = events
            .into_iter()
            .map(|event| match event {
                Event::GetPropertyReply {
                    name,
                    result: PropertyData::Str(text),
                    reply_userdata,
                } if name == "mpv-version" && text.starts_with("mpv ") => reply_userdata,
                other => panic!("unexpected reply {other:?}"),
            })
            .collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, (0..32).collect::<Vec<_>>());
    }

    #[test]
    fn separate_handles_have_independent_wait_locks_and_event_queues() {
        let first = Mpv::new().unwrap();
        let second = first.create_client(None).unwrap();
        let _held = first.event_lock.lock().unwrap();
        second.get_property_async(2, "pause", Format::Flag).unwrap();
        assert!(matches!(
            next_property(&second),
            Event::GetPropertyReply {
                reply_userdata: 2,
                ..
            }
        ));
        drop(_held);
        first.get_property_async(1, "pause", Format::Flag).unwrap();
        assert!(matches!(
            next_property(&first),
            Event::GetPropertyReply {
                reply_userdata: 1,
                ..
            }
        ));
    }
}
