use serde_json::json;
use std::{
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use wallpaperengine_media::web;
use web::{Extent, Frame, Session, SessionConfig, SharedBudget, StopReason};

fn config() -> SessionConfig {
    let host = PathBuf::from(
        std::env::var_os("WALLPAPERENGINE_WEB_HOST").expect("set WALLPAPERENGINE_WEB_HOST"),
    );
    let root = std::env::var_os("WEB_FIXTURE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/rewrite/fixtures/web")
        });
    let mut config = SessionConfig::new(host, root, Extent::new(160, 96).unwrap());
    config.slot_capacity = 320 * 192 * 4;
    config.properties = json!({"fixturetoggle":{"value":true}});
    config
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn preset_file_and_directory_are_available_through_scoped_urls() {
    let directory = std::env::temp_dir().join(format!("web-preset-assets-{}", std::process::id()));
    let root = directory.join("wallpaper");
    let preset = directory.join("preset");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(preset.join("images")).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(preset.join("logo a.png"), png.get_ref()).unwrap();
    std::fs::write(preset.join("images/background.png"), png.get_ref()).unwrap();
    std::os::unix::fs::symlink("images", preset.join("alias")).unwrap();
    std::fs::write(preset.join("private.txt"), "private").unwrap();
    std::fs::write(preset.join("private.png"), png.get_ref()).unwrap();
    let html = r#"
        <body style="background:rgb(255,0,0)"><div id="background" style="position:absolute;left:0;top:0;width:50%;height:100%"></div>
        <script>
        window.wallpaperPropertyListener = { async applyUserProperties(p) {
            const load = src => new Promise(resolve => {
                const image = new Image(); image.onload = () => resolve(true);
                image.onerror = () => resolve(false); image.src = src;
            });
            const logo = await load('file:///' + p.logo.value);
            const background = await load('file:///' + p.background.value + '/background.png');
            document.getElementById('background').style.backgroundImage = 'url("file:///' + p.background.value + '/background.png")';
            const privateFile = await fetch('file:///__lwe_property/0/private.txt')
                .then(response => response.ok, () => false);
            const absolute = await load(__OUTSIDE_URL__);
            const alias = await load('file:///' + p.alias.value + '/background.png');
            const missing = await load('file:///' + p.missing.value);
            const otherOrigin = await new Promise(resolve => {
                addEventListener('message', event => resolve(event.data), {once:true});
                const frame = document.createElement('iframe');
                frame.src = 'data:text/html,' + encodeURIComponent('<script>function load(u){return new Promise(r=>{let i=new Image();i.onload=()=>r(true);i.onerror=()=>r(false);i.src=u})}Promise.all([load("file:///' + p.logo.value + '"),load("wp://root/' + p.logo.value + '")]).then(v=>parent.postMessage(v.some(Boolean),"*"));<\/script>');
                document.body.appendChild(frame);
            });
            if (logo && background && !privateFile && !absolute && !alias && !missing && !otherOrigin) document.body.style.background = 'rgb(80,160,40)';
        }};
        </script></body>
    "#;
    let outside_url = format!("file://{}", preset.join("private.png").display());
    let html = html.replace(
        "__OUTSIDE_URL__",
        &serde_json::to_string(&outside_url).unwrap(),
    );
    std::fs::write(root.join("index.html"), html).unwrap();
    let mut cfg = config();
    cfg.root = root;
    cfg.properties = json!({
        "logo": {"value":"__lwe_property/0/logo%20a.png"},
        "background": {"value":"__lwe_property/1"},
        "alias": {"value":"__lwe_property/2"},
        "missing": {"value":"__lwe_property/3/missing.png"}
    });
    cfg.property_assets = vec![
        web::PropertyAsset {
            root: preset.clone(),
            relative: "logo a.png".into(),
            directory: false,
        },
        web::PropertyAsset {
            root: preset.clone(),
            relative: "images".into(),
            directory: true,
        },
        web::PropertyAsset {
            root: preset.clone(),
            relative: "alias".into(),
            directory: true,
        },
        web::PropertyAsset {
            root: preset,
            relative: "missing.png".into(),
            directory: false,
        },
    ];
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    let frame = wait_frame(&mut session, [40, 160, 80, 255]);
    let size = frame.extent();
    let offset = ((size.height() / 2 * size.width() + size.width() / 4) * 4) as usize;
    assert_eq!(&frame.pixels()[offset..offset + 4], &[0, 0, 255, 255]);
    drop(frame);
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn ordinary_web_assets_keep_the_property_prefix_without_mounts() {
    let root = std::env::temp_dir().join(format!("web-property-prefix-{}", std::process::id()));
    std::fs::create_dir_all(root.join("__lwe_property")).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(root.join("__lwe_property/image.png"), png.into_inner()).unwrap();
    std::fs::write(
        root.join("index.html"),
        r#"
        <body style="background:red"><script>
        const image = new Image();
        image.onload = () => document.body.style.background = 'rgb(80,160,40)';
        image.src = 'wp://root/__lwe_property/image.png';
        </script></body>
    "#,
    )
    .unwrap();
    let mut cfg = config();
    cfg.root = root;
    cfg.properties = json!({});
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    drop(wait_frame(&mut session, [40, 160, 80, 255]));
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn webgl_startup_alert_reports_the_wallpapers_error_instead_of_a_frame() {
    let root = std::env::temp_dir().join(format!("web-startup-alert-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    std::fs::write(
        root.join("index.html"),
        r#"<body style="margin:0;background:black"><canvas></canvas><script>
alert('An informational alert.');
const gl = document.querySelector('canvas').getContext('webgl');
if (!gl) alert('WebGL is unavailable.');
</script>"#,
    )
    .unwrap();
    let mut cfg = config();
    cfg.root = root;
    cfg.properties = json!({});
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        session.poll().unwrap();
        assert!(
            session.latest_frame().unwrap().is_none(),
            "the browser published a frame despite the startup error"
        );
        if let Some(error) = session.failure() {
            assert!(error.contains("WebGL is unavailable."), "{error}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "startup alert did not report an error"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn webgl_startup_alert_allows_a_working_canvas_fallback() {
    let root = std::env::temp_dir().join(format!("web-startup-fallback-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    std::fs::write(
        root.join("index.html"),
        r#"<body style="background:black"><canvas hidden></canvas><script>
const canvas = document.querySelector('canvas');
if (!canvas.getContext('webgl') && canvas.getContext('2d')) {
    alert('Fell back to a working 2D canvas.');
    document.body.style.background = 'rgb(80,160,40)';
}
</script>"#,
    )
    .unwrap();
    let mut cfg = config();
    cfg.root = root;
    cfg.properties = json!({});
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    drop(wait_frame(&mut session, [40, 160, 80, 255]));
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

fn wait_frame(session: &mut Session, color: [u8; 4]) -> Frame {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(
            session.poll().unwrap().is_none(),
            "premature completion: {:?}",
            session.failure()
        );
        assert!(session.failure().is_none(), "{:?}", session.failure());
        if let Some(frame) = session.latest_frame().unwrap() {
            let size = frame.extent();
            let offset = ((size.height() / 2 * size.width() + size.width() * 3 / 4) * 4) as usize;
            if frame.pixels()[offset..offset + 4] == color {
                return frame;
            }
        }
        assert!(
            Instant::now() < deadline,
            "frame deadline, loaded={}",
            session.loaded()
        );
        thread::sleep(Duration::from_millis(3));
    }
}
fn stop(session: &mut Session) -> web::Shutdown {
    session.request_stop().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(report) = session.poll().unwrap() {
            return report;
        }
        assert!(Instant::now() < deadline, "shutdown deadline");
        thread::sleep(Duration::from_millis(2));
    }
}
fn descendants(pid: u32) -> Vec<u32> {
    let path = format!("/proc/{pid}/task/{pid}/children");
    let mut result = vec![pid];
    if let Ok(text) = std::fs::read_to_string(path) {
        for child in text
            .split_whitespace()
            .filter_map(|s| s.parse::<u32>().ok())
        {
            result.extend(descendants(child));
        }
    }
    result
}
fn assert_reaped(pids: &[u32]) {
    for pid in pids {
        assert!(
            !PathBuf::from(format!("/proc/{pid}")).exists(),
            "owned pid {pid} remains"
        );
    }
}

fn direct_child(pid: u32) -> u32 {
    let text = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
    let children: Vec<u32> = text
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    assert_eq!(children.len(), 1);
    children[0]
}
fn external_worker(session: &Session) -> u32 {
    direct_child(session.supervisor_pid().unwrap())
}

fn signal_owned_worker(session: &Session, signal: i32) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let pid = external_worker(session);
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    assert!(raw >= 0, "pidfd_open: {}", std::io::Error::last_os_error());
    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let parent = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert_eq!(
        parent,
        session.supervisor_pid().unwrap(),
        "pidfd target must still be this session's worker"
    );
    assert_eq!(
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        },
        0
    );
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn fixed_html_pixels_resize_properties_reload_and_graceful_reaping() {
    let baseline_fds = std::fs::read_dir("/proc/self/fd").unwrap().count();
    let budget = SharedBudget::default();
    let mut session = Session::spawn(config(), budget.clone()).unwrap();
    let old = wait_frame(&mut session, [80, 160, 40, 255]);
    assert_eq!(
        &old.pixels()[(48 * 160 + 40) * 4..(48 * 160 + 40) * 4 + 4],
        &[32, 128, 223, 255]
    );
    let held = old.pixels().to_vec();
    let reserved = budget.cpu_used();
    let generation = session.generation();
    assert!(session.resize(Extent::new(321, 193).unwrap()).is_err());
    assert_eq!(session.generation(), generation);
    assert_eq!(budget.cpu_used(), reserved);
    session.resize(Extent::new(320, 192).unwrap()).unwrap();
    let resized = wait_frame(&mut session, [80, 160, 40, 255]);
    assert_eq!(resized.extent(), Extent::new(320, 192).unwrap());
    assert!(resized.generation() > old.generation());
    assert_eq!(old.pixels(), held);
    drop(resized);
    drop(old);
    session
        .set_properties(json!({"fixturetoggle":{"value":false}}))
        .unwrap();
    drop(wait_frame(&mut session, [80, 40, 160, 255]));
    session.reload().unwrap();
    drop(wait_frame(&mut session, [80, 40, 160, 255]));
    let pids = descendants(external_worker(&session));
    assert!(pids.len() > 1, "CEF should have subprocesses");
    let report = stop(&mut session);
    assert_eq!(report.reason, StopReason::Graceful);
    assert_eq!(report.worker_status, 0);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.cpu_used(), 0);
    assert_reaped(&pids);
    assert_eq!(
        std::fs::read_dir("/proc/self/fd").unwrap().count(),
        baseline_fds
    );
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn stopped_worker_hits_one_deadline_and_reaps_cef_children_during_resize() {
    let mut cfg = config();
    cfg.shutdown_timeout = Duration::from_millis(120);
    let budget = SharedBudget::default();
    let mut session = Session::spawn(cfg, budget.clone()).unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    let pids = descendants(external_worker(&session));
    signal_owned_worker(&session, libc::SIGSTOP);
    session.resize(Extent::new(320, 192).unwrap()).unwrap();
    let before = Instant::now();
    session.request_stop().unwrap();
    session.request_stop().unwrap();
    let report = stop(&mut session);
    assert_eq!(report.reason, StopReason::Deadline);
    assert!(before.elapsed() >= Duration::from_millis(100));
    assert!(before.elapsed() < Duration::from_secs(3));
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.cpu_used(), 0);
    assert_reaped(&pids);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn crashed_worker_is_not_restarted_and_descendants_are_reaped() {
    let mut session = Session::spawn(config(), SharedBudget::default()).unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    let pids = descendants(external_worker(&session));
    signal_owned_worker(&session, libc::SIGKILL);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(report) = session.poll().unwrap() {
            assert_eq!(report.reason, StopReason::WorkerFailure);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_reaped(&pids);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn missing_entry_fails_and_releases_budget() {
    let mut cfg = config();
    cfg.entry = "absent.html?x=1#fragment".into();
    let budget = SharedBudget::default();
    let mut session = Session::spawn(cfg, budget.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(report) = session.poll().unwrap() {
            assert_eq!(report.reason, StopReason::WorkerFailure);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.cpu_used(), 0);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn three_held_frames_preserve_pixels_and_resume_static_resize_after_return() {
    let mut session = Session::spawn(config(), SharedBudget::default()).unwrap();
    let first = wait_frame(&mut session, [80, 160, 40, 255]);
    session
        .set_properties(json!({"fixturetoggle":{"value":false}}))
        .unwrap();
    let second = wait_frame(&mut session, [80, 40, 160, 255]);
    session
        .set_properties(json!({"fixturetoggle":{"value":true}}))
        .unwrap();
    let third = wait_frame(&mut session, [80, 160, 40, 255]);
    let first_bytes = first.pixels().to_vec();
    let second_bytes = second.pixels().to_vec();
    session.resize(Extent::new(320, 192).unwrap()).unwrap();
    for _ in 0..100 {
        assert!(session.poll().unwrap().is_none());
        assert!(session.latest_frame().unwrap().is_none());
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(first.pixels(), first_bytes);
    assert_eq!(second.pixels(), second_bytes);
    drop(third);
    let resized = wait_frame(&mut session, [80, 160, 40, 255]);
    assert_eq!(resized.extent(), Extent::new(320, 192).unwrap());
    drop(resized);
    session.request_stop().unwrap();
    for _ in 0..100 {
        assert!(
            session.poll().unwrap().is_none(),
            "must wait for outstanding frame resources"
        );
        thread::sleep(Duration::from_millis(2));
    }
    drop(first);
    drop(second);
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn slow_receiver_gets_latest_paint_without_growing_the_image_budget() {
    let budget = SharedBudget::default();
    let mut session = Session::spawn(config(), budget.clone()).unwrap();
    let first = wait_frame(&mut session, [80, 160, 40, 255]);
    let first_number = first.number();
    drop(first);
    let reserved = budget.used();
    for i in 0..10 {
        session
            .set_properties(json!({"fixturetoggle":{"value":i%2!=0}}))
            .unwrap();
        for _ in 0..50 {
            session.poll().unwrap();
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(budget.used(), reserved);
    }
    let latest = session.latest_frame().unwrap().expect("latest frame");
    assert!(latest.number() > first_number + 3);
    assert_eq!(
        &latest.pixels()[(48 * 160 + 120) * 4..(48 * 160 + 120) * 4 + 4],
        &[80, 160, 40, 255]
    );
    drop(latest);
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn query_fragment_and_typed_properties_survive_reload_once_per_document() {
    let directory =
        std::env::temp_dir().join(format!("web-host-properties-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory.clone());
    let mut cfg = config();
    let text = "'\"\\\n\u{2028}\u{2029}</script> 日本語";
    let script = format!(
        r##"<script>
      let applied=0;
      window.wallpaperPropertyListener={{applyUserProperties(p){{
        const valid=++applied===1 && p.fixturetoggle.value===true && p.amount.value===2.5 && p.caption.value==={} && p.image.value==="" && p.mode.text==="Fill screen" && location.search==="?hello=world" && location.hash==="#fragment";
        property.dataset.value=String(valid);
      }}}};
    </script>"##,
        serde_json::to_string(text)
            .unwrap()
            .replace('<', "\\u003c")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    );
    let html = std::fs::read_to_string(cfg.root.join("index.html"))
        .unwrap()
        .replace("</html>", &format!("{script}</html>"));
    std::fs::write(directory.join("index.html"), html).unwrap();
    cfg.root = directory;
    cfg.entry = "index.html?hello=world#fragment".into();
    cfg.properties = json!({"fixturetoggle":{"value":true},"amount":{"value":2.5},"caption":{"value":text},"image":{"value":""},"mode":{"value":"fill","text":"Fill screen"}});
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    session.reload().unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn dropping_sessions_keeps_budget_and_reaper_slot_until_supervisor_cleanup() {
    use std::{
        num::NonZeroUsize,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
    };
    let budget = SharedBudget::with_session_limit(8 * 1024 * 1024, NonZeroUsize::new(1).unwrap());
    let mut session = Session::spawn(config(), budget.clone()).unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    let worker_pids = descendants(external_worker(&session));
    let supervisor = session.supervisor_pid().unwrap();
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, supervisor, 0) };
    assert!(raw >= 0);
    struct Resume(OwnedFd, bool);
    impl Drop for Resume {
        fn drop(&mut self) {
            if self.1 {
                return;
            }
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    self.0.as_raw_fd(),
                    libc::SIGCONT,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
            }
        }
    }
    let mut resume = Resume(unsafe { OwnedFd::from_raw_fd(raw as i32) }, false);
    let status = std::fs::read_to_string(format!("/proc/{supervisor}/status")).unwrap();
    let parent = status
        .lines()
        .find_map(|l| l.strip_prefix("PPid:"))
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert_eq!(parent, std::process::id());
    assert_eq!(
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                resume.0.as_raw_fd(),
                libc::SIGSTOP,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        },
        0
    );
    let reserved = budget.used();
    drop(session);
    for _ in 0..32 {
        assert!(Session::spawn(config(), budget.clone()).is_err());
        assert_eq!(budget.used(), reserved);
        assert_eq!(budget.sessions(), 1);
    }
    assert_eq!(
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                resume.0.as_raw_fd(),
                libc::SIGCONT,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        },
        0,
        "primary SIGCONT must succeed"
    );
    resume.1 = true;
    drop(resume);
    let deadline = Instant::now() + Duration::from_secs(10);
    while budget.sessions() != 0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.cpu_used(), 0);
    assert_reaped(&worker_pids);
    assert!(!PathBuf::from(format!("/proc/{supervisor}")).exists());
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn session_survives_the_calling_thread_and_reaps_through_its_owner() {
    let budget = SharedBudget::default();
    let other = budget.clone();
    let mut session = thread::spawn(move || Session::spawn(config(), other).unwrap())
        .join()
        .unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
    assert_eq!(budget.sessions(), 0);
    assert_eq!(budget.cpu_used(), 0);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn listeners_exist_before_page_scripts_and_receive_environment_and_property_differences() {
    let directory = std::env::temp_dir().join(format!("web-host-api-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory.clone());
    std::fs::write(directory.join("index.html"), r#"<html><body><script>
    let fps = false, audio = false, media = false, initialized = false, changed = false;
    function draw() {
        document.body.style.background = fps && audio && media && initialized ? (changed ? 'rgb(40,80,160)' : 'rgb(40,160,80)') : 'rgb(160,40,80)';
    }
    window.wallpaperPropertyListener = {
        applyGeneralProperties(p) { fps = p.fps === 30; draw(); },
        applyUserProperties(p) {
            if (!initialized) initialized = typeof p.enabled?.value === 'boolean' && p.untouched?.value === 7;
            else { changed = p.enabled?.value === true; if (p.untouched !== undefined) initialized = false; }
            draw();
        }
    };
    window.wallpaperRegisterAudioListener(a => { audio = a.length === 128 && a[0] === 0.25 && a[64] === 0.75; draw(); });
    window.wallpaperRegisterMediaPropertiesListener(p => { media = p.title === 'track'; draw(); });
    </script></body></html>"#).unwrap();
    let mut cfg = config();
    cfg.root = directory;
    cfg.properties = json!({"enabled":{"value":false},"untouched":{"value":7}});
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    let mut audio = vec![0.25; 128];
    audio[64] = 0.75;
    session
        .set_environment(json!({"audio":audio,"media":{"properties":{"title":"track"}}}))
        .unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    session
        .set_properties(json!({"enabled":{"value":true}}))
        .unwrap();
    drop(wait_frame(&mut session, [160, 80, 40, 255]));
    session.reload().unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn pointer_drag_reports_buttons_and_surface_leave() {
    let directory = std::env::temp_dir().join(format!("web-host-pointer-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory.clone());
    std::fs::write(directory.join("index.html"), r#"<html><body style="margin:0;width:100vw;height:100vh;background:rgb(160,40,80)"><script>
    document.addEventListener('mousedown', event => {
        if (event.button === 0 && event.buttons === 1 && event.clientX === 20 && event.clientY === 30)
            document.body.style.background = 'rgb(40,160,80)';
    });
    document.addEventListener('mousemove', event => {
        if (event.buttons === 1 && event.clientX === 40 && event.clientY === 50)
            document.body.style.background = 'rgb(40,80,160)';
    });
    document.addEventListener('mouseup', event => {
        if (event.buttons === 0) document.body.style.background = 'rgb(160,160,40)';
    });
    document.addEventListener('mouseout', event => {
        if (!event.relatedTarget) document.body.style.background = 'rgb(160,40,160)';
    });
    </script></body></html>"#).unwrap();
    let mut cfg = config();
    cfg.root = directory;
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    drop(wait_frame(&mut session, [80, 40, 160, 255]));
    session.pointer(20, 30, Some((0, true))).unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    session.pointer(40, 50, None).unwrap();
    drop(wait_frame(&mut session, [160, 80, 40, 255]));
    session.pointer(40, 50, Some((0, false))).unwrap();
    drop(wait_frame(&mut session, [40, 160, 160, 255]));
    session.pointer_leave(40, 50).unwrap();
    drop(wait_frame(&mut session, [160, 40, 160, 255]));
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn album_artwork_reaches_the_thumbnail_listener_as_png_and_releases_its_budget() {
    use base64::Engine;
    use std::io::Cursor;
    let directory = std::env::temp_dir().join(format!("web-host-artwork-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory.clone());
    std::fs::write(directory.join("index.html"), r#"<html><body style="background:rgb(160,40,80)"><script>
    let track = false, cover = false;
    function draw() { document.body.style.background = track && cover ? 'rgb(40,160,80)' : 'rgb(160,40,80)'; }
    window.wallpaperRegisterMediaPropertiesListener(event => { track = event.title === 'track'; draw(); });
    window.wallpaperRegisterMediaThumbnailListener(event => {
        cover = false; draw();
        if (!event.thumbnail) return;
        const image = new Image();
        image.onload = () => {
            const canvas = document.createElement('canvas'); canvas.width = canvas.height = 2;
            const context = canvas.getContext('2d'); context.drawImage(image,0,0);
            const pixel = context.getImageData(0,0,1,1).data;
            cover = pixel[0] === 255 && pixel[1] === 0 && pixel[2] === 0 &&
                event.primaryColor === '#ff0000' && event.textColor === '#000000' &&
                typeof event.secondaryColor === 'string' && typeof event.tertiaryColor === 'string' &&
                event.highContrastColor === '#000000'; draw();
        };
        image.src = event.thumbnail;
    });
    </script></body></html>"#).unwrap();
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let artwork = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png.into_inner())
    );
    let mut cfg = config();
    cfg.root = directory;
    let budget = SharedBudget::default();
    let mut playback = web::Playback::start(
        web::RequestIdentity::new(77).unwrap(),
        cfg,
        budget.clone(),
        web::PlaybackAudio::Silent,
    )
    .unwrap();
    loop {
        match playback.set_environment(
            json!({"media":{"properties":{"title":"track"}}}),
            Some(&artwork),
        ) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1))
            }
            Err(error) => panic!("{error}"),
        }
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "thumbnail frame deadline");
        if let Ok(Some(frame)) = playback.latest_frame(None) {
            let web::FrameUpdate::Full(frame) = frame.frame else {
                panic!("no upload base was supplied");
            };
            let offset = (48 * 160 + 120) * 4;
            if frame.pixels()[offset..offset + 4] == [80, 160, 40, 255] {
                break;
            }
        }
        thread::sleep(Duration::from_millis(3));
    }
    let receipt = playback.stop();
    drop(playback);
    let deadline = Instant::now() + Duration::from_secs(10);
    while receipt.poll() == web::StopProgress::Pending {
        assert!(Instant::now() < deadline, "artwork cleanup deadline");
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(receipt.poll(), web::StopProgress::Completed);
    assert_eq!(budget.cpu_used(), 0);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn paused_page_freezes_timers_and_audio_then_applies_pending_properties() {
    let directory = std::env::temp_dir().join(format!("web-host-pause-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(directory.clone());
    std::fs::write(directory.join("index.html"), r#"<html><body style="background:rgb(40,160,80)"><script>
    let ticks = 0, stoppedTicks = 0, stoppedAudio = 0, resumed = false, timerOK = false, audioOK = false, propertyOK = false;
    const audio = new AudioContext(); const oscillator = audio.createOscillator(); oscillator.connect(audio.destination); oscillator.start(); audio.resume();
    setInterval(() => ++ticks,10);
    function draw() {
        if (resumed) document.body.style.background = !timerOK ? 'rgb(160,40,80)' : !audioOK ? 'rgb(160,160,40)' : propertyOK ? 'rgb(40,80,160)' : 'rgb(40,160,80)';
    }
    window.wallpaperPropertyListener = {
        setPaused(paused) {
            if (paused) { stoppedTicks = ticks; stoppedAudio = audio.currentTime; }
            else { resumed = true; timerOK = ticks <= stoppedTicks + 2; audioOK = audio.currentTime - stoppedAudio < 0.08; draw(); }
        },
        applyUserProperties(properties) { if (properties.updated?.value === 123) { propertyOK = true; draw(); } }
    };
    </script></body></html>"#).unwrap();
    let mut cfg = config();
    cfg.root = directory;
    let mut session = Session::spawn(cfg, SharedBudget::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        session.poll().unwrap();
        while session.next_pcm().unwrap().is_some() {}
        if let Some(frame) = session.latest_frame().unwrap() {
            if frame.pixels()[(48 * 160 + 120) * 4..(48 * 160 + 120) * 4 + 4] == [80, 160, 40, 255]
            {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "initial audio page frame deadline"
        );
        thread::sleep(Duration::from_millis(2));
    }
    session.set_paused(true).unwrap();
    let until = Instant::now() + Duration::from_millis(250);
    while Instant::now() < until {
        session.poll().unwrap();
        while session.next_pcm().unwrap().is_some() {}
        thread::sleep(Duration::from_millis(2));
    }
    session
        .set_properties(json!({"updated":{"value":123}}))
        .unwrap();
    session.set_paused(false).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut pixel = Vec::new();
    loop {
        session.poll().unwrap();
        while session.next_pcm().unwrap().is_some() {}
        if let Some(frame) = session.latest_frame().unwrap() {
            pixel = frame.pixels()[(48 * 160 + 120) * 4..(48 * 160 + 120) * 4 + 4].to_vec();
            if pixel == [160, 80, 40, 255] {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "pause did not freeze both clocks: {pixel:?}"
        );
        thread::sleep(Duration::from_millis(3));
    }
    session.set_paused(true).unwrap();
    let until = Instant::now() + Duration::from_millis(20);
    while Instant::now() < until {
        session.poll().unwrap();
        while session.next_pcm().unwrap().is_some() {}
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}

#[test]
#[ignore = "requires the dedicated CEF host"]
fn initially_paused_page_prepares_one_frame_and_stops_gracefully() {
    let mut session = Session::spawn(config(), SharedBudget::default()).unwrap();
    session.set_paused(true).unwrap();
    drop(wait_frame(&mut session, [80, 160, 40, 255]));
    assert_eq!(stop(&mut session).reason, StopReason::Graceful);
}
