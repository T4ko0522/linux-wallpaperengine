//! Process-main SDL ownership. Clients enqueue requests and never call SDL.
use std::{
    any::Any,
    cell::{RefCell, UnsafeCell},
    collections::VecDeque,
    ffi::{CStr, c_char, c_int, c_void},
    io,
    marker::PhantomData,
    ptr::NonNull,
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const MAX_REQUESTS: usize = 64;
static CLAIMED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioFailure {
    OpenFailed,
    OwnerLost,
    Panicked,
}

/// The handler separates callback state from main-thread-only cleanup state.
///
/// # Safety
/// Implementations must permit render and reap to overlap, while every other
/// lifecycle method runs with render excluded. All lifecycle methods are called
/// serially on the service thread. A live poll runs under SDL's device lock and
/// may detach resources, but must leave freeing them to reap or closed.
pub(crate) unsafe trait AudioHandler: Send + Sync {
    /// # Safety
    /// Serialized for this handler and excluded by the device lock.
    unsafe fn render(&self, output: &mut [f32]);
    /// # Safety
    /// Run only on the owner with callbacks excluded.
    unsafe fn poll(&self, shutdown: bool) -> bool;
    /// # Safety
    /// Run only on the owner after open and before callbacks start.
    unsafe fn opened(&self);
    /// # Safety
    /// Run only on the owner outside the callback lock.
    unsafe fn reap(&self);
    /// # Safety
    /// Run only on the owner after callback quiescence. Return false while
    /// cleanup is pending.
    unsafe fn closed(&self, failure: Option<AudioFailure>) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioDiagnostics {
    pub owner_tid: i32,
    pub last_native_tid: i32,
    pub native_calls: u64,
    pub wrong_thread_calls: u64,
    pub live_devices: usize,
    pub initialized: bool,
    pub outstanding: usize,
}

struct Inbox {
    accepting: bool,
    pending: VecDeque<Box<Callback>>,
}

struct Queue {
    inbox: Mutex<Inbox>,
    outstanding: AtomicUsize,
    capacity: usize,
}

/// Cloneable request endpoint. Keeping a client alive does not keep SDL alive.
#[derive(Clone)]
pub struct AudioClient(Arc<Queue>);

impl AudioClient {
    pub(crate) fn submit(&self, handler: Box<dyn AudioHandler>) -> io::Result<()> {
        self.enqueue(Box::new(Callback::new(handler)))
    }

    fn enqueue(&self, callback: Box<Callback>) -> io::Result<()> {
        let mut inbox = self.0.inbox.try_lock().map_err(|error| match error {
            std::sync::TryLockError::WouldBlock => {
                io::Error::new(io::ErrorKind::WouldBlock, "audio request queue busy")
            }
            std::sync::TryLockError::Poisoned(_) => {
                io::Error::new(io::ErrorKind::BrokenPipe, "audio request queue failed")
            }
        })?;
        if !inbox.accepting {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "audio runtime is shutting down or gone",
            ));
        }
        if self.0.outstanding.load(Ordering::Acquire) >= self.0.capacity {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "audio runtime capacity exhausted",
            ));
        }
        self.0.outstanding.fetch_add(1, Ordering::AcqRel);
        inbox.pending.push_back(callback);
        Ok(())
    }
}

/// Native-endian interleaved stereo F32 at 48 kHz, at most 512 frames per call.
pub type ManagedAudioCallback = unsafe extern "C" fn(*mut c_void, *mut f32, u32);

#[derive(Default, Debug)]
struct ManagedStatus {
    opened: bool,
    started: bool,
    terminal: Option<Option<AudioFailure>>,
    failure_reason: Option<String>,
}

#[derive(Default, Debug)]
struct ManagedControl {
    start: AtomicBool,
    close: AtomicBool,
    status: Mutex<ManagedStatus>,
    changed: Condvar,
}

impl ManagedControl {
    fn update(&self, f: impl FnOnce(&mut ManagedStatus)) {
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut status);
        self.changed.notify_all();
    }

    fn wait(
        &self,
        ready: impl Fn(&ManagedStatus) -> bool,
    ) -> std::sync::MutexGuard<'_, ManagedStatus> {
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        while !ready(&status) {
            status = self.changed.wait(status).unwrap_or_else(|e| e.into_inner());
        }
        status
    }
}

fn require_worker() -> io::Result<()> {
    if unsafe { libc::gettid() == libc::getpid() } {
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "synchronous audio request on process main thread",
        ))
    } else {
        Ok(())
    }
}

fn managed_failure(failure: Option<AudioFailure>, reason: Option<&str>) -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        reason.map_or_else(
            || format!("audio device terminated: {failure:?}"),
            str::to_owned,
        ),
    )
}

impl AudioClient {
    /// Opens a paused device synchronously on a non-main thread. The main
    /// thread must continue pumping; it must not join a waiting client first.
    /// There is no timeout: failure is returned only once callback storage is
    /// removed and the reserved slot returned (or submission was rejected).
    ///
    /// # Safety
    /// `userdata` and everything the callback accesses must be transferable to
    /// SDL's callback thread and remain valid until `close_and_quiesce` succeeds
    /// (or open fails). Callbacks are serialized per device. Before `start`, the
    /// caller may initialize this storage; start publishes those writes. After
    /// start, concurrent access requires synchronization. The callback must not
    /// unwind, reenter this API, block, or retain the output pointer. Its output
    /// is initialized silence, writable only for `frames * 2` samples. A leaked
    /// token does not end this lifetime obligation. Runtime shutdown may stop
    /// callbacks early; it does not transfer ownership of userdata.
    pub unsafe fn open_paused(
        &self,
        callback: ManagedAudioCallback,
        userdata: *mut c_void,
    ) -> io::Result<ManagedAudioDevice> {
        require_worker()?;
        let control = Arc::new(ManagedControl::default());
        let mut request = Callback::new(Box::new(ManagedHandler {
            callback,
            userdata,
            control: control.clone(),
        }));
        request.managed = Some(control.clone());
        self.enqueue(Box::new(request))?;
        let status = control.wait(|s| s.opened || s.terminal.is_some());
        if let Some(failure) = status.terminal {
            return Err(managed_failure(failure, status.failure_reason.as_deref()));
        }
        drop(status);
        Ok(ManagedAudioDevice { control })
    }
}

/// Reserved device slot. Explicit close is required. Dropping an unquiesced
/// token aborts the process, including during unwinding: silently detaching raw
/// userdata would permit use-after-free. Once the runtime has completed cleanup,
/// Drop is harmless. The token can move between control threads.
#[derive(Debug)]
#[must_use = "close_and_quiesce before releasing callback userdata"]
pub struct ManagedAudioDevice {
    control: Arc<ManagedControl>,
}

impl ManagedAudioDevice {
    /// Publishes preceding writes and waits for main to start SDL. A second
    /// start is rejected. A failure still requires close before freeing userdata.
    pub fn start(&mut self) -> io::Result<()> {
        require_worker()?;
        if self.control.start.swap(true, Ordering::AcqRel) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "audio device already started",
            ));
        }
        let status = self.control.wait(|s| s.started || s.terminal.is_some());
        if let Some(failure) = status.terminal {
            Err(managed_failure(failure, status.failure_reason.as_deref()))
        } else {
            Ok(())
        }
    }

    /// Waits for native close, callback storage removal, and slot return. This
    /// succeeds even after owner loss: it certifies quiescence, not playback.
    /// On the process main thread returns the unchanged token in `Err` without
    /// requesting close; move it to a worker and keep pumping thereupon.
    /// Consuming the token makes repeated close impossible.
    pub fn close_and_quiesce(self) -> Result<(), Self> {
        if require_worker().is_err() {
            return Err(self);
        }
        self.control.close.store(true, Ordering::Release);
        drop(self.control.wait(|s| s.terminal.is_some()));
        Ok(())
    }
}

impl Drop for ManagedAudioDevice {
    fn drop(&mut self) {
        if self
            .control
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal
            .is_none()
        {
            std::process::abort();
        }
    }
}

struct ManagedHandler {
    callback: ManagedAudioCallback,
    userdata: *mut c_void,
    control: Arc<ManagedControl>,
}
// SAFETY: open_paused's caller guarantees transfer, lifetime and exclusive or
// synchronized access to userdata. Only SDL invokes render, serially per device.
unsafe impl Send for ManagedHandler {}
unsafe impl Sync for ManagedHandler {}
unsafe impl AudioHandler for ManagedHandler {
    unsafe fn render(&self, output: &mut [f32]) {
        for chunk in output.chunks_mut(512 * 2) {
            unsafe { (self.callback)(self.userdata, chunk.as_mut_ptr(), (chunk.len() / 2) as u32) };
        }
    }
    unsafe fn poll(&self, shutdown: bool) -> bool {
        shutdown || self.control.close.load(Ordering::Acquire)
    }
    unsafe fn opened(&self) {}
    unsafe fn reap(&self) {}
    unsafe fn closed(&self, _: Option<AudioFailure>) -> bool {
        true
    }
}

struct Claim;
impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED.store(false, Ordering::Release);
    }
}

/// Unique SDL audio owner on the Linux process main thread. Device operations
/// may block in `pump` or during destruction. Drive the service on a thread
/// separate from render/control clients.
pub struct AudioRuntime {
    service: Service<Native>,
    owner_tid: i32,
    _claim: Claim,
    _main_thread: PhantomData<Rc<()>>,
}

impl AudioRuntime {
    /// Acquires the process audio owner without initializing SDL.
    ///
    /// # Safety
    /// Until the runtime has been destroyed, all process SDL use, including
    /// calls made by libraries, must go through it except for the mix operation
    /// described below. No other SDL owner, initialized SDL subsystem, or live
    /// device may coexist with this runtime.
    ///
    /// After this runtime has initialized SDL, a callback for one of its
    /// managed devices may call `SDL_MixAudioFormat` with `AUDIO_F32SYS` and
    /// volume in `0..=128`. For the duration of the call, both buffers must
    /// contain initialized, correctly aligned `f32` samples over the full byte
    /// length, which must be a multiple of the sample size. The destination
    /// requires exclusive access and must not overlap the source, which must
    /// stay readable and unmodified.
    ///
    /// This exception requires the fixed [sdl2-compat 2.32.68] and [SDL 3.4.10]
    /// builds. The compatibility function scales volume by 128 and delegates
    /// directly to `SDL3_MixAudio`. The [volume check] and native-endian F32
    /// branch use rounding and sample arithmetic on the caller's buffers
    /// without accessing device or subsystem state. The exception covers only
    /// this call, format, callback context, and pair of builds.
    ///
    /// [sdl2-compat 2.32.68]: https://github.com/libsdl-org/sdl2-compat/blob/84b4032aef2742f79bd7b4317a22b84b0fe14155/src/sdl2_compat.c#L8179-L8201
    /// [SDL 3.4.10]: https://github.com/libsdl-org/SDL/blob/8e37db5e797b6167f3a00d697d816a684bd259c7/src/audio/SDL_mixer.c#L235-L286
    /// [volume check]: https://github.com/libsdl-org/SDL/blob/8e37db5e797b6167f3a00d697d816a684bd259c7/src/audio/SDL_mixer.c#L89-L95
    pub unsafe fn new(capacity: usize) -> io::Result<Self> {
        let owner_tid = unsafe { libc::gettid() };
        if owner_tid != unsafe { libc::getpid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "audio runtime requires the Linux process main thread",
            ));
        }
        if !(1..=MAX_REQUESTS).contains(&capacity) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "audio runtime capacity must be in 1..=64",
            ));
        }
        CLAIMED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                io::Error::new(io::ErrorKind::AlreadyExists, "audio runtime already exists")
            })?;
        let claim = Claim;
        Ok(Self {
            service: Service::new(capacity, Native::default()),
            owner_tid,
            _claim: claim,
            _main_thread: PhantomData,
        })
    }

    pub fn client(&self) -> AudioClient {
        self.service.client()
    }

    /// Makes one pass over pending, active, and closing requests. Calls SDL on
    /// this thread and can wait for the backend or for a callback to leave SDL.
    pub fn pump(&mut self) {
        self.service.pump(None);
    }

    /// Rejects further requests. Call `pump` until `is_shutdown` is true.
    pub fn shutdown(&mut self) {
        self.service.shutdown();
    }

    pub fn is_shutdown(&self) -> bool {
        self.service.shutdown
            && !self.service.initialized
            && self.service.entries.is_empty()
            && self.service.queue.outstanding.load(Ordering::Acquire) == 0
    }

    pub fn diagnostics(&self) -> AudioDiagnostics {
        let stats = *self.service.driver.stats.borrow();
        AudioDiagnostics {
            owner_tid: self.owner_tid,
            last_native_tid: stats.last_native_tid,
            native_calls: stats.native_calls,
            wrong_thread_calls: stats.wrong_thread_calls,
            live_devices: self
                .service
                .entries
                .iter()
                .filter(|entry| entry.device.is_some())
                .count(),
            initialized: self.service.initialized,
            outstanding: self.service.queue.outstanding.load(Ordering::Acquire),
        }
    }
}

type PanicPayload = Box<dyn Any + Send>;

struct Callback {
    managed: Option<Arc<ManagedControl>>,
    panicked: AtomicBool,
    handler: Box<dyn AudioHandler>,
    panic_payload: UnsafeCell<Option<PanicPayload>>,
}

impl Callback {
    fn new(handler: Box<dyn AudioHandler>) -> Self {
        Self {
            managed: None,
            panicked: AtomicBool::new(false),
            handler,
            panic_payload: UnsafeCell::new(None),
        }
    }

    fn with_handler<T>(&self, f: impl FnOnce(&dyn AudioHandler) -> T) -> Result<T, AudioFailure> {
        catch_handler(|| f(&*self.handler))
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        if let Some(payload) = self.panic_payload.get_mut().take() {
            dispose_panic_payload(payload);
        }
    }
}

// Pending storage remains Send. After acceptance by the main pump, convert it
// to a raw owner. Moving the registry entry must not reborrow the userdata
// allocation while SDL retains a raw pointer to it.
struct CallbackOwner(NonNull<Callback>);
impl CallbackOwner {
    fn new(callback: Box<Callback>) -> Self {
        // Box::into_raw never returns null.
        Self(unsafe { NonNull::new_unchecked(Box::into_raw(callback)) })
    }

    fn get(&self) -> &Callback {
        // SAFETY: This owner holds the allocation, and SDL and the pump touch
        // mutable contents only through UnsafeCell with device synchronization.
        unsafe { self.0.as_ref() }
    }

    fn user_data(&self) -> *mut c_void {
        self.0.as_ptr().cast()
    }
}
impl Drop for CallbackOwner {
    fn drop(&mut self) {
        // SAFETY: The corresponding device is unopened or has quiesced, and
        // this is the unique owner of the allocation created in new.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

fn dispose_panic_payload(payload: PanicPayload) {
    if let Err(secondary) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload)))
    {
        // A hostile panic payload destructor can itself panic with another
        // hostile payload. Limit this to one leaked secondary payload.
        std::mem::forget(secondary);
    }
}

fn catch_handler<T>(f: impl FnOnce() -> T) -> Result<T, AudioFailure> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => Ok(result),
        Err(payload) => {
            dispose_panic_payload(payload);
            Err(AudioFailure::Panicked)
        }
    }
}

unsafe extern "C" fn audio_callback(user: *mut c_void, stream: *mut u8, bytes: c_int) {
    if bytes <= 0 {
        return;
    }
    let bytes = bytes as usize;
    // SDL provides a writable buffer. Initialize it before forming a typed
    // slice, and leave silence if the negotiated layout is violated.
    unsafe { std::ptr::write_bytes(stream, 0, bytes) };
    if bytes % 8 != 0 || !stream.cast::<f32>().is_aligned() {
        return;
    }
    // SDL serializes callbacks for one device, holds the same device lock as
    // the main pump. The opened format is native-endian stereo f32.
    let callback = unsafe { &*user.cast::<Callback>() };
    let output = unsafe { std::slice::from_raw_parts_mut(stream.cast::<f32>(), bytes / 4) };
    if callback.panicked.load(Ordering::Acquire) {
        return;
    }
    // A healthy render path does not allocate or block. On panic, the process
    // panic hook may do either. Keep the first payload for disposal on main
    // after quiescence, and suppress every later render for this device.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        callback.handler.render(output);
    }));
    if let Err(payload) = result {
        output.fill(0.0);
        unsafe { *callback.panic_payload.get() = Some(payload) };
        callback.panicked.store(true, Ordering::Release);
    }
}

/// # Safety
/// `locked` excludes callbacks for the full closure. Dropping a device
/// quiesces every callback before returning, including when already paused.
unsafe trait Device {
    fn start(&self);
    fn locked<T>(&self, f: impl FnOnce() -> T) -> T;
}

/// # Safety
/// `open` returns a paused device and retains callback userdata only for
/// that device's lifetime. It does not retain userdata on open failure.
unsafe trait Driver {
    type Device: Device;
    fn init(&mut self) -> io::Result<()>;
    fn quit(&mut self);
    fn open(&mut self, callback: *mut c_void) -> io::Result<Self::Device>;
}

enum Stage {
    Pending,
    Paused,
    Running,
    Closing(Option<AudioFailure>),
}

struct Entry<D> {
    // Declaration order closes/quiesces SDL before freeing callback storage
    // even if a main thread operation unexpectedly unwinds.
    device: Option<D>,
    callback: CallbackOwner,
    stage: Stage,
}

impl<D: Device> Entry<D> {
    fn close(&mut self, failure: Option<AudioFailure>) {
        self.stage = Stage::Closing(failure);
        drop(self.device.take());
        // One callback could have run after poll released the device lock.
        // The panic status is final only once close has quiesced callbacks.
        let failure = if self.callback.get().panicked.load(Ordering::Acquire) {
            Some(AudioFailure::Panicked)
        } else {
            failure
        };
        self.stage = Stage::Closing(failure);
    }

    fn reap(&self) -> Result<(), AudioFailure> {
        // The caller never holds SDL's lock. Cleanup can free memory and take
        // the CPU budget mutex while the live callback continues rendering.
        self.callback
            .get()
            .with_handler(|handler| unsafe { handler.reap() })
    }

    fn step(
        &mut self,
        driver: &mut impl Driver<Device = D>,
        initialized: &mut bool,
        shutdown: bool,
        lost: Option<AudioFailure>,
    ) -> bool {
        match self.stage {
            Stage::Pending => {
                // No native callback exists before a pending request opens.
                let poll = unsafe {
                    self.callback
                        .get()
                        .with_handler(|handler| handler.poll(shutdown))
                };
                match poll {
                    Err(failure) => self.close(Some(failure)),
                    Ok(true) => self.close(lost),
                    Ok(false) if shutdown => self.close(lost),
                    Ok(false) => {
                        // A stop can detach one input while this request is
                        // pending. Reap it before potentially slow SDL open.
                        if let Err(failure) = self.reap() {
                            self.close(Some(failure));
                        } else {
                            self.open(driver, initialized);
                        }
                    }
                }
            }
            Stage::Paused => {
                let control = self
                    .callback
                    .get()
                    .managed
                    .as_ref()
                    .expect("managed paused device");
                if shutdown || control.close.load(Ordering::Acquire) {
                    self.close(lost);
                } else if control.start.load(Ordering::Acquire) {
                    self.device.as_ref().expect("paused device").start();
                    self.stage = Stage::Running;
                    control.update(|s| s.started = true);
                }
            }
            Stage::Running => {
                let device = self.device.as_ref().expect("running audio device");
                let poll = catch_handler(|| {
                    device.locked(|| {
                        let callback = self.callback.get();
                        if callback.panicked.load(Ordering::Acquire) {
                            return Err(AudioFailure::Panicked);
                        }
                        // Device lock excludes callbacks. On panic its guard
                        // releases the lock before payload disposal on main.
                        Ok(unsafe { callback.handler.poll(shutdown) })
                    })
                })
                .and_then(|poll| poll);
                match poll {
                    Err(failure) => self.close(Some(failure)),
                    Ok(stop) if stop || shutdown => self.close(lost),
                    Ok(_) => {
                        if let Err(failure) = self.reap() {
                            self.close(Some(failure));
                        }
                    }
                }
            }
            Stage::Closing(None) if lost.is_some() => self.stage = Stage::Closing(lost),
            Stage::Closing(_) => {}
        }

        if let Stage::Closing(failure) = self.stage {
            // The native handle was destroyed and all callbacks have returned.
            match unsafe {
                self.callback
                    .get()
                    .with_handler(|handler| handler.closed(failure))
            } {
                Ok(done) => return done,
                // A failed cleanup hook is terminal. Native close already
                // returned, so dropping the handler is safe and allows its
                // owner-loss fallback to publish failure.
                Err(_) => return true,
            }
        }
        false
    }

    fn open(&mut self, driver: &mut impl Driver<Device = D>, initialized: &mut bool) {
        let opened = (|| {
            if !*initialized {
                driver.init()?;
                *initialized = true;
            }
            driver.open(self.callback.user_data())
        })();
        match opened {
            Ok(device) => self.device = Some(device),
            Err(error) => {
                let reason = format!("audio device initialization failed: {error}");
                crate::log_diagnostic(format_args!("{reason}"));
                if let Some(control) = &self.callback.get().managed {
                    control.update(|status| status.failure_reason = Some(reason));
                }
            }
        }
        if let Some(device) = &self.device {
            // SDL opens the device paused. Only start callbacks after the
            // handler has received its opened event.
            match unsafe { self.callback.get().with_handler(|handler| handler.opened()) } {
                Ok(()) => {
                    if let Some(control) = &self.callback.get().managed {
                        self.stage = Stage::Paused;
                        control.update(|s| s.opened = true);
                    } else {
                        self.stage = Stage::Running;
                        device.start();
                    }
                }
                Err(failure) => self.close(Some(failure)),
            }
        } else {
            self.close(Some(AudioFailure::OpenFailed));
        }
    }
}

struct Service<D: Driver> {
    queue: Arc<Queue>,
    entries: Vec<Entry<D::Device>>,
    driver: D,
    initialized: bool,
    shutdown: bool,
}

impl<D: Driver> Service<D> {
    fn new(capacity: usize, driver: D) -> Self {
        Self {
            queue: Arc::new(Queue {
                inbox: Mutex::new(Inbox {
                    accepting: true,
                    pending: VecDeque::with_capacity(capacity),
                }),
                outstanding: AtomicUsize::new(0),
                capacity,
            }),
            entries: Vec::with_capacity(capacity),
            driver,
            initialized: false,
            shutdown: false,
        }
    }

    fn client(&self) -> AudioClient {
        AudioClient(self.queue.clone())
    }

    fn shutdown(&mut self) {
        let mut inbox = self
            .queue
            .inbox
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        inbox.accepting = false;
        self.shutdown = true;
    }

    fn pump(&mut self, lost: Option<AudioFailure>) {
        {
            let mut inbox = self
                .queue
                .inbox
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for callback in inbox.pending.drain(..) {
                self.entries.push(Entry {
                    device: None,
                    callback: CallbackOwner::new(callback),
                    stage: Stage::Pending,
                });
            }
        }
        let mut index = 0;
        while index < self.entries.len() {
            if self.entries[index].step(
                &mut self.driver,
                &mut self.initialized,
                self.shutdown,
                lost,
            ) {
                let entry = self.entries.swap_remove(index);
                let control = entry.callback.get().managed.clone();
                let failure = match entry.stage {
                    Stage::Closing(failure) => failure,
                    _ => unreachable!("only closed entries complete"),
                };
                let dropped = catch_handler(|| drop(entry));
                self.queue.outstanding.fetch_sub(1, Ordering::AcqRel);
                if let Some(control) = control {
                    control.update(|s| s.terminal = Some(dropped.err().or(failure)));
                }
            } else {
                index += 1;
            }
        }
        if self.shutdown && self.entries.is_empty() && self.initialized {
            self.driver.quit();
            self.initialized = false;
        }
    }
}

impl<D: Driver> Drop for Service<D> {
    fn drop(&mut self) {
        self.shutdown();
        loop {
            self.pump(Some(AudioFailure::OwnerLost));
            if self.entries.is_empty() {
                break;
            }
            // Destruction is a main-thread shutdown boundary. A producer that
            // already borrowed a ring must finish before the failure receipt.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NativeStats {
    native_calls: u64,
    wrong_thread_calls: u64,
    last_native_tid: i32,
}

unsafe extern "C" {
    fn lwe_audio_runtime_init(stats: *mut NativeStats) -> c_int;
    fn lwe_audio_runtime_error() -> *const c_char;
    fn lwe_audio_runtime_quit(stats: *mut NativeStats);
    fn lwe_audio_runtime_open(
        stats: *mut NativeStats,
        callback: unsafe extern "C" fn(*mut c_void, *mut u8, c_int),
        user: *mut c_void,
    ) -> *mut c_void;
    fn lwe_audio_runtime_start(stats: *mut NativeStats, device: *mut c_void);
    fn lwe_audio_runtime_lock(stats: *mut NativeStats, device: *mut c_void);
    fn lwe_audio_runtime_unlock(stats: *mut NativeStats, device: *mut c_void);
    fn lwe_audio_runtime_close(stats: *mut NativeStats, device: *mut c_void);
}

#[derive(Default)]
struct Native {
    stats: Rc<RefCell<NativeStats>>,
}

struct NativeDevice {
    stats: Rc<RefCell<NativeStats>>,
    handle: NonNull<c_void>,
}

// SAFETY: The shim opens SDL devices paused, and either returns the only
// handle to an open device or closes it before returning failure.
unsafe impl Driver for Native {
    type Device = NativeDevice;

    fn init(&mut self) -> io::Result<()> {
        if unsafe { lwe_audio_runtime_init(&mut *self.stats.borrow_mut()) } == 0 {
            Ok(())
        } else {
            Err(native_audio_error("SDL audio initialization"))
        }
    }

    fn quit(&mut self) {
        unsafe { lwe_audio_runtime_quit(&mut *self.stats.borrow_mut()) };
    }

    fn open(&mut self, callback: *mut c_void) -> io::Result<Self::Device> {
        let handle = unsafe {
            lwe_audio_runtime_open(&mut *self.stats.borrow_mut(), audio_callback, callback)
        };
        Ok(NativeDevice {
            stats: self.stats.clone(),
            handle: NonNull::new(handle)
                .ok_or_else(|| native_audio_error("SDL audio device open"))?,
        })
    }
}

fn native_audio_error(operation: &str) -> io::Error {
    // SDL's error buffer belongs to this thread. Copy before another SDL call.
    let message = unsafe { CStr::from_ptr(lwe_audio_runtime_error()) }.to_string_lossy();
    io::Error::other(format!("{operation}: {message}"))
}

// SAFETY: SDL's lock serializes main-thread edits with the callback. Drop
// closes the SDL device and waits for all callbacks to quiesce.
unsafe impl Device for NativeDevice {
    fn start(&self) {
        unsafe { lwe_audio_runtime_start(&mut *self.stats.borrow_mut(), self.handle.as_ptr()) };
    }

    fn locked<T>(&self, f: impl FnOnce() -> T) -> T {
        struct Unlock<'a>(&'a NativeDevice);
        impl Drop for Unlock<'_> {
            fn drop(&mut self) {
                unsafe {
                    lwe_audio_runtime_unlock(
                        &mut *self.0.stats.borrow_mut(),
                        self.0.handle.as_ptr(),
                    )
                };
            }
        }

        unsafe { lwe_audio_runtime_lock(&mut *self.stats.borrow_mut(), self.handle.as_ptr()) };
        let _unlock = Unlock(self);
        f()
    }
}

impl Drop for NativeDevice {
    fn drop(&mut self) {
        unsafe { lwe_audio_runtime_close(&mut *self.stats.borrow_mut(), self.handle.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::mpsc::{self, Receiver, Sender},
        time::Duration,
    };

    #[derive(Default)]
    struct State {
        stop: AtomicBool,
        fail_render: AtomicBool,
        fail_closed: AtomicBool,
        lock_probe: Option<Arc<AtomicBool>>,
        reaped_outside_lock: AtomicUsize,
        closed: Mutex<Option<Option<AudioFailure>>>,
    }

    struct Handler(Arc<State>);

    // SAFETY: All shared test state uses atomics or a mutex.
    unsafe impl AudioHandler for Handler {
        unsafe fn render(&self, _: &mut [f32]) {
            assert!(
                !self.0.fail_render.load(Ordering::Acquire),
                "render failure"
            );
        }

        unsafe fn poll(&self, shutdown: bool) -> bool {
            shutdown || self.0.stop.load(Ordering::Acquire)
        }

        unsafe fn opened(&self) {}

        unsafe fn reap(&self) {
            if let Some(lock) = &self.0.lock_probe {
                assert!(!lock.load(Ordering::Acquire), "reap under device lock");
                self.0.reaped_outside_lock.fetch_add(1, Ordering::AcqRel);
            }
        }

        unsafe fn closed(&self, failure: Option<AudioFailure>) -> bool {
            assert!(
                !self.0.fail_closed.load(Ordering::Acquire),
                "cleanup failure"
            );
            *self.0.closed.lock().unwrap() = Some(failure);
            true
        }
    }

    #[derive(Default)]
    struct FakeDriver {
        fail_init: bool,
        close_gate: Option<(Sender<()>, Receiver<()>)>,
        open_gate: Option<(Sender<()>, Receiver<()>)>,
        callback_in_close: bool,
        callback_on_start: bool,
        fail_open: bool,
        lock_probe: Option<Arc<AtomicBool>>,
    }

    struct FakeDevice {
        close_gate: Option<(Sender<()>, Receiver<()>)>,
        final_callback: Option<*mut c_void>,
        start_callback: Option<*mut c_void>,
        lock_probe: Option<Arc<AtomicBool>>,
    }

    // SAFETY: No callback runs before start, and none after FakeDevice::drop.
    unsafe impl Driver for FakeDriver {
        type Device = FakeDevice;

        fn init(&mut self) -> io::Result<()> {
            if self.fail_init {
                Err(io::Error::other("injected SDL audio backend unavailable"))
            } else {
                Ok(())
            }
        }

        fn quit(&mut self) {}

        fn open(&mut self, callback: *mut c_void) -> io::Result<Self::Device> {
            if let Some((entered, release)) = self.open_gate.take() {
                entered.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            if self.fail_open {
                return Err(io::Error::other("injected audio device denied"));
            }
            Ok(FakeDevice {
                close_gate: self.close_gate.take(),
                final_callback: self.callback_in_close.then_some(callback),
                start_callback: self.callback_on_start.then_some(callback),
                lock_probe: self.lock_probe.clone(),
            })
        }
    }

    // SAFETY: The fake invokes any callback synchronously in Drop. It cannot
    // overlap the lock closure, and returns only after the callback exits.
    unsafe impl Device for FakeDevice {
        fn start(&self) {
            if let Some(callback) = self.start_callback {
                let mut samples = [9.0_f32; 2050];
                unsafe { audio_callback(callback, samples.as_mut_ptr().cast(), 8200) };
                assert!(samples.iter().all(|sample| *sample == 0.25));
            }
        }

        fn locked<T>(&self, f: impl FnOnce() -> T) -> T {
            struct Unlock<'a>(&'a AtomicBool);
            impl Drop for Unlock<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _unlock = self.lock_probe.as_ref().map(|lock| {
                lock.store(true, Ordering::Release);
                Unlock(lock)
            });
            f()
        }
    }

    impl Drop for FakeDevice {
        fn drop(&mut self) {
            if let Some((entered, release)) = self.close_gate.take() {
                let _ = entered.send(());
                let _ = release.recv_timeout(Duration::from_secs(3));
            }
            if let Some(callback) = self.final_callback {
                let mut samples = [1.0_f32; 2];
                // Models a final native callback after the main pump has
                // released its lock and before close has returned.
                unsafe { audio_callback(callback, samples.as_mut_ptr().cast(), 8) };
                assert_eq!(samples, [0.0, 0.0]);
            }
        }
    }

    fn submit(service: &Service<FakeDriver>) -> Arc<State> {
        let state = Arc::new(State::default());
        service
            .client()
            .submit(Box::new(Handler(state.clone())))
            .unwrap();
        state
    }

    fn open_test(
        client: &AudioClient,
        callback: ManagedAudioCallback,
        userdata: *mut c_void,
    ) -> ManagedAudioDevice {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match unsafe { client.open_paused(callback, userdata) } {
                Ok(device) => return device,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::yield_now();
                }
                Err(error) => panic!("{error}"),
            }
        }
    }

    unsafe extern "C" fn noop(_: *mut c_void, _: *mut f32, _: u32) {}

    fn drive(service: &mut Service<FakeDriver>, worker: &std::thread::JoinHandle<()>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !worker.is_finished() {
            assert!(std::time::Instant::now() < deadline, "worker deadline");
            service.pump(None);
            std::thread::yield_now();
        }
    }

    fn finish(worker: std::thread::JoinHandle<()>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !worker.is_finished() {
            assert!(std::time::Instant::now() < deadline, "waiter not woken");
            std::thread::sleep(Duration::from_millis(1));
        }
        worker.join().unwrap();
    }

    #[test]
    fn managed_inflight_open_keeps_userdata_until_driver_returns() {
        for fail_open in [false, true] {
            let (entered, entered_wait) = mpsc::channel();
            let (release, release_wait) = mpsc::channel();
            let (result, result_wait) = mpsc::channel();
            let mut service = Service::new(
                1,
                FakeDriver {
                    fail_open,
                    open_gate: Some((entered, release_wait)),
                    ..FakeDriver::default()
                },
            );
            let client = service.client();
            let worker = std::thread::spawn(move || {
                let device = unsafe { client.open_paused(noop, std::ptr::null_mut()) };
                result.send(device.is_ok()).unwrap();
                if let Ok(device) = device {
                    device.close_and_quiesce().unwrap();
                }
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while service.queue.outstanding.load(Ordering::Acquire) == 0 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            let observer = std::thread::spawn(move || {
                entered_wait.recv_timeout(Duration::from_secs(3)).unwrap();
                assert!(matches!(
                    result_wait.recv_timeout(Duration::from_millis(30)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
                release.send(()).unwrap();
                assert_eq!(
                    result_wait.recv_timeout(Duration::from_secs(3)).unwrap(),
                    !fail_open
                );
            });
            drive(&mut service, &worker);
            finish(worker);
            finish(observer);
        }
    }

    #[test]
    fn managed_paused_publication_chunking_and_full_queue_close_barrier() {
        struct Data {
            value: f32,
            calls: usize,
            frames: [u32; 3],
        }
        unsafe extern "C" fn render(user: *mut c_void, output: *mut f32, frames: u32) {
            let data = unsafe { &mut *user.cast::<Data>() };
            data.frames[data.calls] = frames;
            data.calls += 1;
            let output = unsafe { std::slice::from_raw_parts_mut(output, frames as usize * 2) };
            assert!(output.iter().all(|v| *v == 0.0));
            output.fill(data.value);
        }
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let mut service = Service::new(
            1,
            FakeDriver {
                callback_on_start: true,
                close_gate: Some((entered, released)),
                ..FakeDriver::default()
            },
        );
        let client = service.client();
        let (paused, is_paused) = mpsc::channel();
        let (resume, resume_wait) = mpsc::channel();
        let (closed, close_wait) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let data = Box::into_raw(Box::new(Data {
                value: 0.0,
                calls: 0,
                frames: [0; 3],
            }));
            let mut device = open_test(&client, render, data.cast());
            assert_eq!(unsafe { (*data).calls }, 0);
            paused.send(device.control.clone()).unwrap();
            resume_wait.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(unsafe { (*data).calls }, 0);
            unsafe { (*data).value = 0.25 };
            assert_eq!(
                unsafe { client.open_paused(noop, std::ptr::null_mut()) }
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock
            );
            device.start().unwrap();
            device.close_and_quiesce().unwrap();
            let data = unsafe { Box::from_raw(data) };
            assert_eq!(data.calls, 3);
            assert_eq!(data.frames, [512, 512, 1]);
            assert_eq!(client.0.outstanding.load(Ordering::Acquire), 0);
            closed.send(()).unwrap();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let control = loop {
            if let Ok(control) = is_paused.try_recv() {
                break control;
            }
            assert!(std::time::Instant::now() < deadline);
            service.pump(None);
            std::thread::yield_now();
        };
        for _ in 0..4 {
            service.pump(None);
        }
        resume.send(()).unwrap();
        let observer = std::thread::spawn(move || {
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(
                control.status.lock().unwrap().terminal.is_none(),
                "terminal before native quiescence"
            );
            assert!(close_wait.try_recv().is_err(), "ack before quiescence");
            release.send(()).unwrap();
            close_wait.recv_timeout(Duration::from_secs(3)).unwrap();
        });
        drive(&mut service, &worker);
        finish(worker);
        finish(observer);
    }

    #[test]
    fn managed_open_failure_preserves_the_device_error() {
        for (fail_init, reason) in [
            (false, "injected audio device denied"),
            (true, "injected SDL audio backend unavailable"),
        ] {
            let mut service = Service::new(
                1,
                FakeDriver {
                    fail_init,
                    fail_open: !fail_init,
                    ..FakeDriver::default()
                },
            );
            let client = service.client();
            let worker = std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                let error = loop {
                    match unsafe { client.open_paused(noop, std::ptr::null_mut()) } {
                        Ok(_) => panic!("device unexpectedly opened"),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            assert!(std::time::Instant::now() < deadline);
                            std::thread::yield_now();
                        }
                        Err(error) => break error,
                    }
                };
                assert!(error.to_string().contains(reason), "{error}");
            });
            drive(&mut service, &worker);
            finish(worker);
            assert_eq!(service.queue.outstanding.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn managed_open_failure_and_pending_shutdown_or_owner_loss_wake_waiter() {
        for mode in 0..3 {
            let mut service = Service::new(
                1,
                FakeDriver {
                    fail_open: mode == 0,
                    ..FakeDriver::default()
                },
            );
            let client = service.client();
            let worker = std::thread::spawn(move || {
                assert!(unsafe { client.open_paused(noop, std::ptr::null_mut()) }.is_err());
                assert_eq!(client.0.outstanding.load(Ordering::Acquire), 0);
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while service.queue.outstanding.load(Ordering::Acquire) == 0 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
            match mode {
                0 => drive(&mut service, &worker),
                1 => {
                    service.shutdown();
                    drive(&mut service, &worker);
                }
                _ => drop(service),
            }
            finish(worker);
        }
    }

    #[test]
    fn managed_shutdown_and_owner_loss_resolve_paused_start_and_close() {
        for lost in [false, true] {
            for operation in 0..4 {
                let mut service = Service::new(1, FakeDriver::default());
                let client = service.client();
                let (opened, opened_wait) = mpsc::channel();
                let (resume, resume_wait) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    let mut device = open_test(&client, noop, std::ptr::null_mut());
                    if operation == 3 {
                        device.start().unwrap();
                    }
                    opened.send(device.control.clone()).unwrap();
                    resume_wait.recv_timeout(Duration::from_secs(3)).unwrap();
                    if operation == 1 {
                        assert!(device.start().is_err());
                    }
                    device.close_and_quiesce().unwrap();
                });
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                let control = loop {
                    if let Ok(control) = opened_wait.try_recv() {
                        break control;
                    }
                    assert!(std::time::Instant::now() < deadline);
                    service.pump(None);
                    std::thread::yield_now();
                };
                if operation != 0 {
                    resume.send(()).unwrap();
                    while !(if operation == 1 {
                        control.start.load(Ordering::Acquire)
                    } else {
                        control.close.load(Ordering::Acquire)
                    }) {
                        assert!(std::time::Instant::now() < deadline);
                        std::thread::yield_now();
                    }
                }
                if lost {
                    drop(service);
                } else {
                    service.shutdown();
                    service.pump(None);
                }
                if operation == 0 {
                    resume.send(()).unwrap();
                }
                finish(worker);
                assert!(control.status.lock().unwrap().terminal.is_some());
            }
        }
    }

    #[test]
    fn malformed_callback_buffer_stays_silent() {
        let control = Arc::new(ManagedControl::default());
        unsafe extern "C" fn forbidden(_: *mut c_void, _: *mut f32, _: u32) {
            std::process::abort();
        }
        let callback = CallbackOwner::new(Box::new(Callback::new(Box::new(ManagedHandler {
            callback: forbidden,
            userdata: std::ptr::null_mut(),
            control,
        }))));
        let mut output = [u32::MAX; 4];
        unsafe { audio_callback(callback.user_data(), output.as_mut_ptr().cast(), 12) };
        assert_eq!(output, [0, 0, 0, u32::MAX]);
        output.fill(u32::MAX);
        unsafe {
            audio_callback(
                callback.user_data(),
                output.as_mut_ptr().cast::<u8>().add(1),
                8,
            )
        };
        let bytes = unsafe { std::slice::from_raw_parts(output.as_ptr().cast::<u8>(), 16) };
        assert_eq!(&bytes[1..9], &[0; 8]);
    }

    #[test]
    fn managed_paused_start_close_releases_slot() {
        unsafe extern "C" fn render(_: *mut c_void, _: *mut f32, frames: u32) {
            assert!(frames <= 512);
        }
        let mut service = Service::new(1, FakeDriver::default());
        let client = service.client();
        let worker = std::thread::spawn(move || {
            let mut device = open_test(&client, render, std::ptr::null_mut());
            device.start().unwrap();
            assert_eq!(
                device.start().unwrap_err().kind(),
                io::ErrorKind::AlreadyExists
            );
            device.close_and_quiesce().unwrap();
            assert_eq!(client.0.outstanding.load(Ordering::Acquire), 0);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !worker.is_finished() {
            assert!(std::time::Instant::now() < deadline);
            service.pump(None);
            std::thread::yield_now();
        }
        finish(worker);
    }

    #[test]
    fn constructor_rejects_worker_thread() {
        let error = std::thread::spawn(|| {
            // SAFETY: The test process has no other SDL owner or device.
            unsafe { AudioRuntime::new(1) }
                .err()
                .expect("worker must be rejected")
        })
        .join()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn blocked_close_keeps_receipt_pending_and_client_responsive() {
        let (entered, wait_until_entered) = mpsc::channel();
        let (release, wait_until_released) = mpsc::channel();
        let mut service = Service::new(
            2,
            FakeDriver {
                close_gate: Some((entered, wait_until_released)),
                ..FakeDriver::default()
            },
        );
        let closing = submit(&service);
        service.pump(None);
        closing.stop.store(true, Ordering::Release);

        let client = service.client();
        let observer = closing.clone();
        let other = Arc::new(State::default());
        let waiting = other.clone();
        let worker = std::thread::spawn(move || {
            wait_until_entered
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
            let pending = observer.closed.lock().unwrap().is_none();
            let accepted = client.submit(Box::new(Handler(waiting)));
            let full = client.submit(Box::new(Handler(Arc::new(State::default()))));
            release.send(()).unwrap();
            (pending, accepted, full)
        });
        service.pump(None);
        let (pending, accepted, full) = worker.join().unwrap();
        assert!(pending, "completion was published before native close");
        accepted.expect("client could not submit while native close was blocked");
        assert_eq!(full.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(*closing.closed.lock().unwrap(), Some(None));
        assert_eq!(*other.closed.lock().unwrap(), None);

        drop(service);
        assert_eq!(
            *other.closed.lock().unwrap(),
            Some(Some(AudioFailure::OwnerLost))
        );
    }

    #[test]
    fn open_failure_releases_capacity_and_reports_failure() {
        let mut service = Service::new(
            1,
            FakeDriver {
                fail_open: true,
                ..FakeDriver::default()
            },
        );
        let state = submit(&service);
        service.pump(None);
        assert_eq!(
            *state.closed.lock().unwrap(),
            Some(Some(AudioFailure::OpenFailed))
        );
        let queued = submit(&service);
        service.shutdown();
        assert_eq!(
            service
                .client()
                .submit(Box::new(Handler(Arc::new(State::default()))))
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        service.pump(None);
        assert_eq!(*queued.closed.lock().unwrap(), Some(None));
        assert!(!service.initialized);
    }

    #[test]
    fn payload_reap_runs_outside_the_device_lock() {
        let lock = Arc::new(AtomicBool::new(false));
        let mut service = Service::new(
            1,
            FakeDriver {
                lock_probe: Some(lock.clone()),
                ..FakeDriver::default()
            },
        );
        let state = Arc::new(State {
            lock_probe: Some(lock),
            ..State::default()
        });
        service
            .client()
            .submit(Box::new(Handler(state.clone())))
            .unwrap();
        service.pump(None);
        assert_eq!(state.reaped_outside_lock.load(Ordering::Acquire), 1);
        service.pump(None);
        assert_eq!(state.reaped_outside_lock.load(Ordering::Acquire), 2);
        assert_eq!(*state.closed.lock().unwrap(), None);
    }

    #[test]
    fn panic_from_final_callback_during_close_is_failure() {
        let mut service = Service::new(
            1,
            FakeDriver {
                callback_in_close: true,
                ..FakeDriver::default()
            },
        );
        let state = submit(&service);
        service.pump(None);
        state.fail_render.store(true, Ordering::Release);
        state.stop.store(true, Ordering::Release);
        service.pump(None);
        assert_eq!(
            *state.closed.lock().unwrap(),
            Some(Some(AudioFailure::Panicked))
        );
    }

    #[test]
    fn panicking_cleanup_cannot_keep_the_service_alive() {
        let mut service = Service::new(1, FakeDriver::default());
        let state = submit(&service);
        service.pump(None);
        state.fail_closed.store(true, Ordering::Release);
        service.shutdown();
        service.pump(None);
        let remaining = service.queue.outstanding.load(Ordering::Acquire);
        // A regression that retries the panic must still let the test drop.
        state.fail_closed.store(false, Ordering::Release);
        assert_eq!(remaining, 0);
        assert!(!service.initialized);
    }
}
