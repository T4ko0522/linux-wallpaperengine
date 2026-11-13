use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use wallpaperengine_media::audio_runtime::{AudioClient, AudioRuntime};
use wallpaperengine_media::web::{AudioGain, AudioOutput, AudioStream, SharedBudget};
use wallpaperengine_media::web::{AudioProgress, Extent, Session, SessionConfig, StopReason};
fn phase(name: &str) {
    // The isolated runner records the monitor's byte offset when this marker appears.
    std::fs::write(
        std::env::var_os("LWE_AUDIO_PHASE").expect("private phase file"),
        name,
    )
    .unwrap();
}
fn pump(
    session: &mut Session,
    input: &mut Option<&mut wallpaperengine_media::web::AudioInput>,
    seconds: f32,
) {
    let end = Instant::now() + Duration::from_secs_f32(seconds);
    while Instant::now() < end {
        assert!(session.poll().unwrap().is_none(), "{:?}", session.failure());
        drop(session.latest_frame().unwrap());
        while let Some(packet) = session.next_pcm().unwrap() {
            if let Some(input) = input {
                input.enqueue(packet).unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
// Silent generic device: mixed lifetime is tested while the monitor isolates
// the Web fixture's 440 Hz gain. Fixed one-atomic userdata allocation.
unsafe extern "C" fn generic_silence(user: *mut std::ffi::c_void, output: *mut f32, frames: u32) {
    assert!(frames <= 512);
    let calls = unsafe { &*user.cast::<std::sync::atomic::AtomicUsize>() };
    let output = unsafe { std::slice::from_raw_parts_mut(output, frames as usize * 2) };
    assert!(output.iter().all(|v| *v == 0.0));
    calls.fetch_add(1, std::sync::atomic::Ordering::Release);
}
fn cef_client(client: AudioClient) {
    assert_eq!(std::env::var("SDL_AUDIODRIVER").unwrap(), "pulseaudio");
    assert!(std::env::var("PULSE_SERVER").unwrap().contains("lwe-pcm-"));
    let budget = SharedBudget::default();
    let config = SessionConfig::new(
        std::env::var_os("WALLPAPERENGINE_WEB_HOST").unwrap().into(),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/web-host/fixtures/pcm"),
        Extent::new(32, 32).unwrap(),
    );
    let mut session = Session::spawn(config, budget.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let stream = loop {
        session.poll().unwrap();
        if let Some(packet) = session.next_pcm().unwrap() {
            break AudioStream::new(packet.session(), packet.generation()).unwrap();
        }
        assert!(Instant::now() < deadline, "{:?}", session.failure());
        std::thread::sleep(Duration::from_millis(1));
    };
    phase("before_open");
    pump(&mut session, &mut None, 3.0);
    let generic_calls = Box::into_raw(Box::new(std::sync::atomic::AtomicUsize::new(0)));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut generic = loop {
        match unsafe { client.open_paused(generic_silence, generic_calls.cast()) } {
            Ok(device) => break device,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(error) => panic!("{error}"),
        }
    };
    let (mut output, [mut input, unused]) = AudioOutput::open(
        &client,
        &budget,
        [stream, AudioStream::new(u64::MAX, 1).unwrap()],
        64,
    )
    .unwrap();
    drop(unused);
    let deadline = Instant::now() + Duration::from_secs(5);
    while output.progress() != AudioProgress::Running {
        assert_eq!(output.progress(), AudioProgress::Pending);
        assert!(Instant::now() < deadline);
        pump(&mut session, &mut Some(&mut input), 0.01);
    }
    phase("zero");
    pump(&mut session, &mut Some(&mut input), 3.0);
    assert_eq!(
        unsafe { (*generic_calls).load(std::sync::atomic::Ordering::Acquire) },
        0
    );
    generic.start().unwrap();
    output.set_gains([
        AudioGain::new(1.0, 0.5, false).unwrap(),
        AudioGain::default(),
    ]);
    phase("half");
    let web_before_half = output.callbacks();
    pump(&mut session, &mut Some(&mut input), 3.0);
    assert_eq!(output.progress(), AudioProgress::Running);
    assert!(output.callbacks() > web_before_half);
    generic.close_and_quiesce().unwrap();
    let generic_count = unsafe { (*generic_calls).load(std::sync::atomic::Ordering::Acquire) };
    assert!(generic_count > 0);
    println!("generic paused=0 active_callbacks={generic_count} closed before Web full gain");
    unsafe { drop(Box::from_raw(generic_calls)) };
    output.set_gains([
        AudioGain::new(1.0, 1.0, false).unwrap(),
        AudioGain::default(),
    ]);
    phase("full");
    pump(&mut session, &mut Some(&mut input), 3.0);
    output.set_gains([
        AudioGain::new(1.0, 1.0, true).unwrap(),
        AudioGain::default(),
    ]);
    phase("muted");
    pump(&mut session, &mut Some(&mut input), 3.0);
    let callbacks = output.callbacks();
    assert!(callbacks > 0);
    let stop = output.stop();
    phase("stopped");
    pump(&mut session, &mut None, 3.0);
    assert_eq!(stop.poll(), AudioProgress::Complete);
    let final_callbacks = output.callbacks();
    pump(&mut session, &mut None, 0.1);
    assert_eq!(output.callbacks(), final_callbacks);
    println!(
        "callbacks={final_callbacks} underflow={:?}",
        output.underflow_frames()
    );
    drop(input);
    drop(output);
    session.request_stop().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(done) = session.poll().unwrap() {
            assert_eq!(done.reason, StopReason::Graceful);
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", session.failure());
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(session);
    assert_eq!(budget.cpu_used(), 0);
    phase("complete");
}

fn cef() {
    let mut runtime = unsafe { AudioRuntime::new(4) }.unwrap();
    let client = runtime.client();
    let worker = std::thread::spawn(move || cef_client(client));
    let mut maximum_live_devices = 0;
    while !worker.is_finished() {
        runtime.pump();
        maximum_live_devices = maximum_live_devices.max(runtime.diagnostics().live_devices);
        std::thread::sleep(Duration::from_millis(1));
    }
    worker.join().unwrap();
    assert_eq!(maximum_live_devices, 2);
    println!("maximum concurrent logical devices={maximum_live_devices}");
    runtime.shutdown();
    runtime.pump();
    assert!(runtime.is_shutdown());
    let diagnostics = runtime.diagnostics();
    assert_eq!(diagnostics.owner_tid, std::process::id() as i32);
    assert_eq!(diagnostics.last_native_tid, diagnostics.owner_tid);
    assert_eq!(diagnostics.wrong_thread_calls, 0);
    assert_eq!(diagnostics.live_devices, 0);
    assert!(!diagnostics.initialized);
    println!("CEF main SDL diagnostics: {diagnostics:?}");
}

fn streams() -> [AudioStream; 2] {
    [
        AudioStream::new(1, 1).unwrap(),
        AudioStream::new(2, 1).unwrap(),
    ]
}
fn spin(runtime: &mut AudioRuntime, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "service deadline: {:?}",
            runtime.diagnostics()
        );
        runtime.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn contracts() {
    assert_eq!(std::env::var("SDL_AUDIODRIVER").unwrap(), "dummy");
    assert!(
        std::thread::spawn(|| unsafe { AudioRuntime::new(2) }.is_err())
            .join()
            .unwrap()
    );
    let mut runtime = unsafe { AudioRuntime::new(2) }.unwrap();
    assert!(
        unsafe { AudioRuntime::new(2) }.is_err(),
        "singleton required"
    );
    assert!(!runtime.diagnostics().initialized);
    assert_eq!(runtime.diagnostics().native_calls, 0);
    let budget = SharedBudget::default();
    let client = runtime.client();
    assert!(AudioOutput::open(&client, &budget, streams(), 0).is_err());
    assert!(AudioOutput::open(&client, &budget, streams(), 65).is_err());
    assert_eq!(budget.cpu_used(), 0);
    let worker_client = client.clone();
    let worker_budget = budget.clone();
    let (first, [old, new]) = std::thread::spawn(move || {
        unsafe extern "C" {
            fn gettid() -> i32;
        }
        println!(
            "client TID {} / process {}",
            unsafe { gettid() },
            std::process::id()
        );
        AudioOutput::open(&worker_client, &worker_budget, streams(), 2).unwrap()
    })
    .join()
    .unwrap();
    let (second, second_inputs) = AudioOutput::open(&client, &budget, streams(), 2).unwrap();
    let reserved = budget.cpu_used();
    assert!(
        AudioOutput::open(&client, &budget, streams(), 2).is_err(),
        "pending request capacity"
    );
    assert_eq!(budget.cpu_used(), reserved);
    assert_eq!(first.progress(), AudioProgress::Pending);
    assert_eq!(
        runtime.diagnostics().native_calls,
        0,
        "client never initializes SDL"
    );
    spin(&mut runtime, || {
        first.progress() == AudioProgress::Running && second.progress() == AudioProgress::Running
    });
    assert_eq!(runtime.diagnostics().live_devices, 2);
    assert!(
        AudioOutput::open(&client, &budget, streams(), 2).is_err(),
        "active requests still consume capacity"
    );
    let receipt = old.stop();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(receipt.poll(), AudioProgress::Pending);
    assert_eq!(budget.cpu_used(), reserved);
    spin(&mut runtime, || receipt.poll() == AudioProgress::Complete);
    assert_eq!(first.progress(), AudioProgress::Running);
    assert_eq!(runtime.diagnostics().live_devices, 2);
    assert_eq!(budget.cpu_used(), reserved * 3 / 4);
    let receipt = first.stop();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(receipt.poll(), AudioProgress::Pending);
    assert_eq!(runtime.diagnostics().live_devices, 2);
    spin(&mut runtime, || receipt.poll() == AudioProgress::Complete);
    assert_eq!(second.progress(), AudioProgress::Running);
    assert_eq!(runtime.diagnostics().live_devices, 1);
    drop(second);
    spin(&mut runtime, || budget.cpu_used() == 0);
    assert_eq!(runtime.diagnostics().live_devices, 0);
    runtime.shutdown();
    assert!(AudioOutput::open(&client, &budget, streams(), 2).is_err());
    runtime.pump();
    assert!(runtime.is_shutdown());
    let diagnostics = runtime.diagnostics();
    assert_eq!(diagnostics.owner_tid, std::process::id() as i32);
    assert_eq!(diagnostics.last_native_tid, diagnostics.owner_tid);
    assert_eq!(diagnostics.wrong_thread_calls, 0);
    assert!(!diagnostics.initialized);
    assert_eq!(diagnostics.outstanding, 0);
    println!("contracts main SDL diagnostics: {diagnostics:?}");
    drop(runtime);
    assert!(AudioOutput::open(&client, &budget, streams(), 2).is_err());
    drop((first, old, new, second_inputs));
    // Lost main owner closes an active native device, then reports failure.
    let mut owner = unsafe { AudioRuntime::new(1) }.unwrap();
    let (output, inputs) = AudioOutput::open(&owner.client(), &budget, streams(), 1).unwrap();
    spin(&mut owner, || output.progress() == AudioProgress::Running);
    drop(owner);
    assert_eq!(output.progress(), AudioProgress::OwnerFailed);
    assert_eq!(budget.cpu_used(), 0);
    drop((output, inputs));
    // Cancel before first pump: no native initialization is required.
    let mut owner = unsafe { AudioRuntime::new(1) }.unwrap();
    let (output, inputs) = AudioOutput::open(&owner.client(), &budget, streams(), 1).unwrap();
    let receipt = output.stop();
    spin(&mut owner, || receipt.poll() == AudioProgress::Complete);
    assert_eq!(owner.diagnostics().native_calls, 0);
    assert_eq!(budget.cpu_used(), 0);
    owner.shutdown();
    owner.pump();
    assert!(owner.is_shutdown());
    drop((output, inputs));
}
fn open_failure() {
    assert_eq!(
        std::env::var("SDL_AUDIODRIVER").unwrap(),
        "lwe-unavailable-driver"
    );
    let mut runtime = unsafe { AudioRuntime::new(1) }.unwrap();
    let budget = SharedBudget::default();
    let (output, _inputs) = AudioOutput::open(&runtime.client(), &budget, streams(), 1).unwrap();
    spin(&mut runtime, || {
        output.progress() == AudioProgress::OpenFailed
    });
    assert_eq!(budget.cpu_used(), 0);
    assert_eq!(runtime.diagnostics().live_devices, 0);
    assert_eq!(runtime.diagnostics().wrong_thread_calls, 0);
    println!("failure main SDL diagnostics: {:?}", runtime.diagnostics());
    runtime.shutdown();
    runtime.pump();
    assert!(runtime.is_shutdown());
}
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("cef") => cef(),
        Some("contracts") => contracts(),
        Some("open-failure") => open_failure(),
        _ => panic!("expected cef / contracts / open-failure"),
    }
}
