//! Standalone process-main fixture (build_signal_fixture.py); never run SDL in libtest.
use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use wallpaperengine_app::daemon::signal::Signals;
unsafe extern "C" fn callback(data: *mut c_void, output: *mut f32, frames: u32) {
    unsafe { &*data.cast::<AtomicUsize>() }.fetch_add(1, Ordering::SeqCst);
    unsafe { std::slice::from_raw_parts_mut(output, frames as usize * 2) }.fill(0.125);
}
extern "C" fn previous_handler(_: i32) {}
fn disposition(signal: i32) -> libc::sigaction {
    unsafe {
        let mut action = std::mem::zeroed();
        assert_eq!(libc::sigaction(signal, std::ptr::null(), &mut action), 0);
        action
    }
}
fn main() -> std::io::Result<()> {
    unsafe {
        // A daemon enables termination even if launched with ignored/blocked signals.
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        libc::signal(libc::SIGINT, previous_handler as *const () as usize);
        let mut mask = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut());
    }
    let term = disposition(libc::SIGTERM);
    let int = disposition(libc::SIGINT);
    let guard = unsafe { Signals::install().unwrap() };
    assert!(!Signals::requested());
    let result = startup_signal_drains_owner();
    assert!(Signals::requested());
    drop(guard);
    assert_eq!(disposition(libc::SIGTERM).sa_sigaction, term.sa_sigaction);
    assert_eq!(disposition(libc::SIGINT).sa_sigaction, int.sa_sigaction);
    unsafe {
        let mut mask = std::mem::zeroed();
        assert_eq!(
            libc::pthread_sigmask(libc::SIG_SETMASK, std::ptr::null(), &mut mask),
            0
        );
        assert_eq!(libc::sigismember(&mask, libc::SIGTERM), 1);
        assert_eq!(libc::sigismember(&mask, libc::SIGINT), 0);
    }
    println!(
        "PASS startup SIGINT, repeated SIGTERM during drop, quiesced callback, lock retention/rebind, disposition/mask restoration"
    );
    result
}
fn startup_signal_drains_owner() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use wallpaperengine_app::daemon::{Clock, Endpoint, Execution, Server, Unavailable};
    use wallpaperengine_media::audio_runtime::ManagedAudioDevice;
    use wallpaperengine_protocol::*;
    use wallpaperengine_runtime::{Dispatch, Ledger, StateHub};
    struct Held {
        device: Option<ManagedAudioDevice>,
        userdata: *mut AtomicUsize,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }
    impl Execution for Held {
        fn shutdown(&mut self) -> std::io::Result<()> {
            if std::env::args().any(|arg| arg == "--fail") {
                Err(std::io::Error::other("injected execution shutdown failure"))
            } else {
                Ok(())
            }
        }
        fn supports(&self, _: &Operation) -> bool {
            false
        }
        fn admission(&self, _: &Operation) -> Result<(), ErrorCode> {
            Err(ErrorCode::UnsupportedOperation)
        }
        fn state_error(&self) -> Option<ProtocolError> {
            None
        }
        fn admitted(&mut self, _: RequestKey, _: Operation) {
            unreachable!()
        }
        fn start(&mut self, _: Dispatch) {
            unreachable!()
        }
        fn tick(
            &mut self,
            l: &mut Ledger<Clock>,
            h: &mut StateHub,
        ) -> Result<Vec<ValidatedMessage>, ErrorCode> {
            Unavailable.tick(l, h)
        }
    }
    impl Drop for Held {
        fn drop(&mut self) {
            self.entered.send(()).unwrap();
            self.release.recv_timeout(Duration::from_secs(3)).unwrap();
            // A second request during destruction cannot skip audio close.
            unsafe {
                libc::raise(libc::SIGTERM);
            }
            if self.device.take().unwrap().close_and_quiesce().is_err() {
                std::process::abort();
            }
            let calls = unsafe { &*self.userdata }.load(Ordering::SeqCst);
            assert!(calls > 0);
            std::thread::sleep(Duration::from_millis(40));
            assert_eq!(unsafe { &*self.userdata }.load(Ordering::SeqCst), calls);
            unsafe { drop(Box::from_raw(self.userdata)) };
        }
    }
    let path = std::env::temp_dir().join(format!("lwe-audio-lock-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (entered, wait) = std::sync::mpsc::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let observed_path = path.clone();
    let observer = std::thread::spawn(move || {
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        let endpoint = Endpoint::new(&observed_path, "fixture").unwrap();
        assert!(
            matches!(Server::bind(&endpoint),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock)
        );
        std::thread::sleep(Duration::from_millis(40));
        release.send(()).unwrap();
    });
    let worker_path = path.clone();
    let outcome = unsafe {
        wallpaperengine_app::daemon::audio_service::run(move |client| {
            let endpoint = Endpoint::new(&worker_path, "fixture")?;
            let server = Server::with_execution_factory(&endpoint, || {
                let userdata = Box::into_raw(Box::new(AtomicUsize::new(0)));
                let mut device = client.open_paused(callback, userdata.cast())?;
                device.start()?;
                // Termination arrives before the factory returns a Server.
                unsafe {
                    libc::raise(libc::SIGINT);
                }
                std::thread::sleep(Duration::from_millis(50));
                assert!(Signals::requested());
                Ok(Held {
                    device: Some(device),
                    userdata,
                    entered,
                    release: gate,
                })
            })?;
            server.run_until(Signals::requested)?;
            Ok(())
        })
    };
    observer.join().unwrap();
    let endpoint = Endpoint::new(&path, "fixture").unwrap();
    drop(Server::bind(&endpoint).unwrap());
    std::fs::remove_dir_all(path).unwrap();
    println!(
        "PASS lock held during audio owner drop; replacement binds after close acknowledgment"
    );
    outcome
}
