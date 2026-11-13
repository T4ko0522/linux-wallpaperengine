//! Standalone main-thread fixture; compile with build_probe.py, not libtest.
#[path = "../../src/render/scene_audio.rs"]
mod scene_audio;
use legacy_scene::raw;
use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use wallpaperengine_media::audio_runtime::AudioRuntime;

unsafe extern "C" fn callback(data: *mut c_void, output: *mut f32, frames: u32) {
    assert!(frames > 0 && frames <= 512);
    let calls = unsafe { &*data.cast::<AtomicUsize>() };
    calls.fetch_add(1, Ordering::SeqCst);
    unsafe { std::slice::from_raw_parts_mut(output, frames as usize * 2) }.fill(0.125);
}
fn main() {
    // Dedicated executable, no other SDL users. Never initialize SDL in libtest.
    let mut runtime = unsafe { AudioRuntime::new(1).unwrap() };
    assert!(!runtime.diagnostics().initialized);
    let client = runtime.client();
    let worker = std::thread::spawn(move || {
        let bridge = scene_audio::Bridge::new(client);
        let api = bridge.raw();
        unsafe { api.retain.unwrap()(api.context) };
        drop(bridge); // retained native context alone keeps the client alive
        let calls = Box::into_raw(Box::new(AtomicUsize::new(0)));
        let spec = raw::AudioSpec {
            struct_size: 20,
            format: raw::AUDIO_F32_NATIVE,
            sample_rate: 48_000,
            channels: 2,
            frames: 512,
        };
        let mut obtained = spec;
        let mut device = std::ptr::dangling_mut::<c_void>();
        for field in 0..5 {
            let mut invalid = spec;
            match field {
                0 => invalid.struct_size = 0,
                1 => invalid.format = 0,
                2 => invalid.sample_rate = 1,
                3 => invalid.channels = 1,
                _ => invalid.frames = 513,
            }
            assert_ne!(
                unsafe {
                    api.open_paused.unwrap()(
                        api.context,
                        &invalid,
                        Some(callback),
                        calls.cast(),
                        &mut device,
                        &mut obtained,
                    )
                },
                0
            );
            assert!(device.is_null());
            assert_eq!(
                [
                    obtained.struct_size,
                    obtained.format,
                    obtained.sample_rate,
                    obtained.channels,
                    obtained.frames
                ],
                [0; 5]
            );
        }
        assert_eq!(
            unsafe {
                api.open_paused.unwrap()(
                    api.context,
                    &spec,
                    Some(callback),
                    calls.cast(),
                    &mut device,
                    &mut obtained,
                )
            },
            0
        );
        assert!(!device.is_null());
        let mut rejected = std::ptr::dangling_mut::<c_void>();
        assert_ne!(
            unsafe {
                api.open_paused.unwrap()(
                    api.context,
                    &spec,
                    Some(callback),
                    calls.cast(),
                    &mut rejected,
                    &mut obtained,
                )
            },
            0
        );
        assert!(
            rejected.is_null(),
            "capacity failure cannot leave a device obligation"
        );
        assert_eq!(obtained.frames, 0);

        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(unsafe { &*calls }.load(Ordering::SeqCst), 0);
        assert_eq!(unsafe { api.start.unwrap()(api.context, device) }, 0);
        // Duplicate start fails but does not consume the close obligation.
        assert_ne!(unsafe { api.start.unwrap()(api.context, device) }, 0);
        let until = Instant::now() + Duration::from_secs(3);
        while unsafe { &*calls }.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            unsafe { api.close_and_quiesce.unwrap()(api.context, device) },
            0
        );
        let count = unsafe { &*calls }.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(unsafe { &*calls }.load(Ordering::SeqCst), count);
        unsafe {
            drop(Box::from_raw(calls));
            api.release.unwrap()(api.context);
        }
        println!(
            "bridge callbacks={count}; invalid specs/retained context/paused/start failure/close passed"
        );
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker.is_finished() {
        assert!(Instant::now() < deadline);
        runtime.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
    worker.join().unwrap();
    runtime.shutdown();
    while !runtime.is_shutdown() {
        runtime.pump();
    }
    let stats = runtime.diagnostics();
    assert_eq!(stats.owner_tid, unsafe { libc::getpid() });
    assert_eq!(stats.wrong_thread_calls, 0);
    assert_eq!((stats.live_devices, stats.outstanding), (0, 0));
    println!("{stats:?}");
    drop(runtime);
    let finished = Arc::new(AtomicUsize::new(0));
    let observed = finished.clone();
    unsafe {
        wallpaperengine_app::daemon::audio_service::run(move |client| {
            // Synchronous work during initialization must already be pumped.
            let calls = Box::into_raw(Box::new(AtomicUsize::new(0)));
            let mut token = client.open_paused(callback, calls.cast())?;
            token.start()?;
            std::thread::sleep(Duration::from_millis(40));
            // Model owner destruction after the control serving phase finishes.
            if token.close_and_quiesce().is_err() {
                std::process::abort();
            }
            assert!((&*calls).load(Ordering::SeqCst) > 0);
            drop(Box::from_raw(calls));
            finished.store(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap()
    };
    assert_eq!(observed.load(Ordering::SeqCst), 1);
    println!("PASS process-main service startup and shutdown progress");
    server_drop_keeps_lock_until_audio_close();
}

fn server_drop_keeps_lock_until_audio_close() {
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
            if self.device.take().unwrap().close_and_quiesce().is_err() {
                std::process::abort();
            }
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
    unsafe {
        wallpaperengine_app::daemon::audio_service::run(move |client| {
            let endpoint = Endpoint::new(&worker_path, "fixture")?;
            let server = Server::with_execution_factory(&endpoint, || {
                let userdata = Box::into_raw(Box::new(AtomicUsize::new(0)));
                let mut device = client.open_paused(callback, userdata.cast())?;
                device.start()?;
                Ok(Held {
                    device: Some(device),
                    userdata,
                    entered,
                    release: gate,
                })
            })?;
            drop(server);
            Ok(())
        })
        .unwrap()
    };
    observer.join().unwrap();
    let endpoint = Endpoint::new(&path, "fixture").unwrap();
    drop(Server::bind(&endpoint).unwrap());
    std::fs::remove_dir_all(path).unwrap();
    println!(
        "PASS lock held during audio owner drop; replacement binds after close acknowledgment"
    );
}
