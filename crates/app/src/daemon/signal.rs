//! Process-main termination requests, installed before SDL or worker startup.
use std::{
    io,
    marker::PhantomData,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(_: libc::c_int) {
    // AtomicBool is lock-free on supported Linux targets. No SDL, allocation,
    // locks or I/O are permitted here, including on a repeated signal.
    STOP.store(true, Ordering::Relaxed);
}

/// Own SIGTERM/SIGINT until all control/render/audio destruction has finished.
/// Repeated signals coalesce; they never bypass resource reclamation.
pub struct Signals {
    previous: [libc::sigaction; 2],
    previous_mask: libc::sigset_t,
    _main_thread: PhantomData<Rc<()>>,
}
impl Signals {
    /// # Safety
    /// Call once on process main, before starting workers or initializing SDL.
    /// No other code may replace these dispositions while this guard is alive.
    /// Drop it on the same thread, after workers and SDL have shut down.
    /// Inherited ignored/blocked termination signals are deliberately enabled
    /// for this daemon lifetime; their original disposition/mask is restored.
    pub unsafe fn install() -> io::Result<Self> {
        let signals = signal_set();
        let mut previous_mask = unsafe { std::mem::zeroed() };
        let error = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &signals, &mut previous_mask) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        STOP.store(false, Ordering::Relaxed);
        let mut previous = unsafe { std::mem::zeroed::<[libc::sigaction; 2]>() };
        let mut action = unsafe { std::mem::zeroed::<libc::sigaction>() };
        action.sa_sigaction = request_stop as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        action.sa_mask = signals;
        for (index, signal) in [libc::SIGTERM, libc::SIGINT].into_iter().enumerate() {
            if unsafe { libc::sigaction(signal, &action, &mut previous[index]) } != 0 {
                let error = io::Error::last_os_error();
                if index == 1 {
                    unsafe {
                        libc::sigaction(libc::SIGTERM, &previous[0], std::ptr::null_mut());
                    }
                }
                unsafe {
                    libc::pthread_sigmask(libc::SIG_SETMASK, &previous_mask, std::ptr::null_mut());
                }
                return Err(error);
            }
        }
        let guard = Self {
            previous,
            previous_mask,
            _main_thread: PhantomData,
        };
        let error =
            unsafe { libc::pthread_sigmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut()) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        Ok(guard)
    }

    pub fn requested() -> bool {
        STOP.load(Ordering::Relaxed)
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        let signals = signal_set();
        unsafe {
            libc::pthread_sigmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
            for (signal, previous) in [libc::SIGTERM, libc::SIGINT]
                .into_iter()
                .zip(&self.previous)
            {
                libc::sigaction(signal, previous, std::ptr::null_mut());
            }
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.previous_mask, std::ptr::null_mut());
        }
    }
}
fn signal_set() -> libc::sigset_t {
    unsafe {
        let mut signals = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGTERM);
        libc::sigaddset(&mut signals, libc::SIGINT);
        signals
    }
}
