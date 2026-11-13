use wallpaperengine_media::web;

#[test]
fn shared_budget_accounts_for_all_sessions_and_releases_reservations() {
    let budget = web::SharedBudget::new(1024);
    let first = web::ImagePool::new(128, budget.clone()).unwrap();
    assert_eq!(budget.used(), 640); // 256-byte header + exactly three 128-byte slots
    assert!(web::ImagePool::new(128, budget.clone()).is_err());
    drop(first);
    assert_eq!(budget.used(), 0);
    assert!(web::ImagePool::new(128, budget).is_ok());
}

#[test]
fn invalid_dimensions_and_overflow_are_rejected_before_spawning() {
    assert!(web::Extent::new(0, 96).is_err());
    assert!(web::Extent::new(u32::MAX, u32::MAX).is_err());
    assert_eq!(web::Extent::new(160, 96).unwrap().byte_len(), 61440);
}

#[test]
fn missing_executable_releases_preallocated_image_budget() {
    use std::{
        num::NonZeroUsize,
        time::{Duration, Instant},
    };
    let budget = web::SharedBudget::with_session_limit(4096, NonZeroUsize::new(1).unwrap());
    let cfg = web::SessionConfig::new(
        "/nonexistent/web-host".into(),
        std::env::temp_dir(),
        web::Extent::new(2, 2).unwrap(),
    );
    assert!(web::Session::spawn(cfg, budget.clone()).is_err());
    let deadline = Instant::now() + Duration::from_secs(3);
    while budget.sessions() != 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(budget.used(), 0);
}

#[test]
fn known_init_exit_without_receipt_is_failure_but_reclaims_budget() {
    use std::{
        num::NonZeroUsize,
        time::{Duration, Instant},
    };
    let budget = web::SharedBudget::with_session_limit(4096, NonZeroUsize::new(1).unwrap());
    // The test executable rejects --namespace-init and exits without DONE.
    let cfg = web::SessionConfig::new(
        std::env::current_exe().unwrap(),
        std::env::temp_dir(),
        web::Extent::new(2, 2).unwrap(),
    );
    let mut session = web::Session::spawn(cfg, budget.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(Some(report)) = session.poll() {
            assert_eq!(report.reason, web::StopReason::HostFailure);
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(session.failure().is_some());
    assert_eq!(budget.sessions(), 0);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.cpu_used(), 0);
}

#[test]
fn profile_reservation_failure_rolls_back_image_before_native_launch() {
    let cpu = wallpaperengine_resources::Budget::new(448).unwrap();
    let budget = web::SharedBudget::with_cpu_budget(
        cpu.clone(),
        4096,
        std::num::NonZeroUsize::new(1).unwrap(),
    );
    let cfg = web::SessionConfig::new(
        std::env::current_exe().unwrap(),
        std::env::temp_dir(),
        web::Extent::new(2, 2).unwrap(),
    );
    let error = match web::Session::spawn(cfg, budget.clone()) {
        Err(e) => e,
        Ok(_) => panic!("profile capacity should reject launch"),
    };
    assert!(error.to_string().contains("CPU budget"));
    assert_eq!(cpu.used(), 0);
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.sessions(), 0);
}

#[test]
fn exec_failure_after_namespace_creation_reclaims_resources() {
    let budget = web::SharedBudget::default();
    let cfg = web::SessionConfig::new(
        "/dev/null".into(),
        std::env::temp_dir(),
        web::Extent::new(2, 2).unwrap(),
    );
    let mut session = web::Session::spawn(cfg, budget.clone()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Ok(Some(report)) = session.poll() {
            assert_eq!(report.reason, web::StopReason::HostFailure);
            assert!(
                session.failure().unwrap().contains("Some(32512)"),
                "exec failure must preserve exit 127"
            );
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(budget.used(), 0);
    assert_eq!(budget.cpu_used(), 0);
    assert_eq!(budget.sessions(), 0);
}
