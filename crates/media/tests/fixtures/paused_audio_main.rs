//! Dedicated process-main probe. At most three device slots, one two-slot Web
//! ring pair, two small userdata boxes, and one worker thread. No user audio:
//! SDL dummy only. A 10-second process deadline bounds ordinary pump waiting.
use std::{
    ffi::c_void,
    io,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wallpaperengine_media::{
    audio_runtime::{AudioClient, AudioRuntime, ManagedAudioDevice},
    web::{AudioGain, AudioOutput, AudioProgress, AudioStream, SharedBudget},
};
struct Data {
    value: f32,
    calls: AtomicUsize,
    bad: AtomicUsize,
}
unsafe extern "C" fn render(user: *mut c_void, output: *mut f32, frames: u32) {
    let data = unsafe { &*user.cast::<Data>() };
    if frames == 0 || frames > 512 || data.value != 0.25 {
        data.bad.fetch_add(1, Ordering::Relaxed);
    }
    let samples = unsafe { std::slice::from_raw_parts_mut(output, frames as usize * 2) };
    if samples.iter().any(|v| *v != 0.0) {
        data.bad.fetch_add(1, Ordering::Relaxed);
    }
    samples.fill(data.value);
    data.calls.fetch_add(1, Ordering::Release);
}
fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn open(client: &AudioClient, data: *mut Data) -> ManagedAudioDevice {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match unsafe { client.open_paused(render, data.cast()) } {
            Ok(device) => return device,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("{e}"),
        }
    }
}
fn main() {
    assert_eq!(std::env::var("SDL_AUDIODRIVER").unwrap(), "dummy");
    let check_drop_abort = std::env::args().nth(1).as_deref() == Some("drop-abort");
    let mut runtime = unsafe { AudioRuntime::new(3) }.unwrap();
    let client = runtime.client();
    assert_eq!(
        unsafe { client.open_paused(render, std::ptr::null_mut()) }
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    let budget = SharedBudget::default();
    let worker_budget = budget.clone();
    let (to_main, from_worker) = mpsc::channel::<ManagedAudioDevice>();
    let (to_worker, from_main) = mpsc::channel::<ManagedAudioDevice>();
    let worker = std::thread::spawn(move || {
        let streams = [
            AudioStream::new(1, 1).unwrap(),
            AudioStream::new(2, 1).unwrap(),
        ];
        let open_deadline = Instant::now() + Duration::from_secs(5);
        let (mut web, inputs) = loop {
            assert!(Instant::now() < open_deadline);
            match AudioOutput::open(&client, &worker_budget, streams, 2) {
                Ok(output) => break output,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(e) => panic!("{e}"),
            }
        };
        until(|| web.progress() == AudioProgress::Running);
        let first_ptr = Box::into_raw(Box::new(Data {
            value: 0.0,
            calls: AtomicUsize::new(0),
            bad: AtomicUsize::new(0),
        }));
        let device = open(&client, first_ptr);
        if check_drop_abort {
            drop(device);
            unreachable!("unclosed Drop must abort");
        }
        to_main.send(device).unwrap();
        let mut device = from_main.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(unsafe { (*first_ptr).calls.load(Ordering::Acquire) }, 0);
        unsafe { (*first_ptr).value = 0.25 };
        let first = unsafe { &*first_ptr };
        device.start().unwrap();
        until(|| first.calls.load(Ordering::Acquire) >= 3);
        let second_ptr = Box::into_raw(Box::new(Data {
            value: 0.25,
            calls: AtomicUsize::new(0),
            bad: AtomicUsize::new(0),
        }));
        let mut second_device = open(&client, second_ptr);
        assert_eq!(
            unsafe { client.open_paused(render, std::ptr::null_mut()) }
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let second = unsafe { &*second_ptr };
        second_device.start().unwrap();
        until(|| second.calls.load(Ordering::Acquire) >= 3);
        device.close_and_quiesce().unwrap();
        let stopped = first.calls.load(Ordering::Acquire);
        let web_before = web.callbacks();
        for gain in [0.0, 0.5, 1.0] {
            web.set_gains([
                AudioGain::new(1.0, gain, false).unwrap(),
                AudioGain::default(),
            ]);
            std::thread::sleep(Duration::from_millis(35));
        }
        assert_eq!(first.calls.load(Ordering::Acquire), stopped);
        assert_eq!(first.bad.load(Ordering::Acquire), 0);
        assert!(web.callbacks() > web_before);
        assert_eq!(web.progress(), AudioProgress::Running);
        let other_before = second.calls.load(Ordering::Acquire);
        let receipt = web.stop();
        until(|| receipt.poll() == AudioProgress::Complete);
        until(|| second.calls.load(Ordering::Acquire) > other_before);
        second_device.close_and_quiesce().unwrap();
        assert_eq!(second.bad.load(Ordering::Acquire), 0);
        drop((web, inputs));
        assert_eq!(worker_budget.cpu_used(), 0);
        println!(
            "paused=0 started={stopped} second={} web_before_close={web_before} callback_errors=0 CPU=0",
            second.calls.load(Ordering::Acquire)
        );
        unsafe {
            drop(Box::from_raw(first_ptr));
            drop(Box::from_raw(second_ptr));
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !worker.is_finished() {
        assert!(Instant::now() < deadline);
        if let Ok(mut device) = from_worker.try_recv() {
            assert_eq!(
                device.start().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            let device = device.close_and_quiesce().unwrap_err();
            to_worker.send(device).unwrap();
        }
        runtime.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
    worker.join().unwrap();
    runtime.shutdown();
    runtime.pump();
    assert!(runtime.is_shutdown());
    assert_eq!(budget.cpu_used(), 0);
    let stats = runtime.diagnostics();
    assert_eq!(stats.owner_tid, std::process::id() as i32);
    assert_eq!(stats.owner_tid, stats.last_native_tid);
    assert_eq!(stats.wrong_thread_calls, 0);
    assert_eq!(stats.live_devices, 0);
    assert_eq!(stats.outstanding, 0);
    println!("{stats:?}");
}
