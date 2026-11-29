use wallpaperengine_resources::{Budget, BudgetError};

#[test]
fn lowering_shared_budget_keeps_live_reservations_and_refuses_new_ones() {
    let budget = Budget::new(20).unwrap();
    let other_consumer = budget.clone();
    let reservation = budget.reserve(15).unwrap();
    assert_eq!(other_consumer.used(), 15);
    other_consumer.set_limit(10).unwrap();
    assert_eq!(reservation.bytes(), 15);
    assert!(matches!(
        other_consumer.reserve(1),
        Err(BudgetError::Capacity)
    ));
    drop(reservation);
    assert!(other_consumer.reserve(10).is_ok());
}

#[test]
fn resize_failure_preserves_existing_charge_and_shrink_works_over_limit() {
    let budget = Budget::new(20).unwrap();
    let mut first = budget.reserve(12).unwrap();
    let second = budget.reserve(7).unwrap();
    assert_eq!(first.resize(14), Err(BudgetError::Capacity));
    assert_eq!(first.bytes(), 12);
    assert_eq!(budget.used(), 19);

    budget.set_limit(15).unwrap();
    assert_eq!(budget.set_limit(0), Err(BudgetError::InvalidLimit));
    assert_eq!(budget.limit(), 15);
    first.resize(10).unwrap();
    assert_eq!(budget.used(), 17);
    assert_eq!(first.resize(11), Err(BudgetError::Capacity));
    drop(second);
    first.resize(15).unwrap();
    assert_eq!(budget.used(), 15);
}

#[test]
fn reservations_identify_shared_ledger_across_consumers() {
    let scene = Budget::new(20).unwrap();
    let web = scene.clone();
    let unrelated = Budget::new(20).unwrap();
    let reservation = scene.reserve(15).unwrap();
    assert!(reservation.belongs_to(&web));
    assert!(!reservation.belongs_to(&unrelated));
    assert!(matches!(web.reserve(6), Err(BudgetError::Capacity)));
    let image = web.reserve(5).unwrap();
    assert_eq!(scene.used(), 20);
    drop(reservation);
    assert_eq!(web.used(), 5);
    drop(image);
    assert_eq!(scene.used(), 0);
}

#[test]
fn defaults_to_two_gib_and_rejects_zero_limit() {
    assert_eq!(Budget::default().limit(), 2_147_483_648);
    assert!(matches!(Budget::new(0), Err(BudgetError::InvalidLimit)));
}

#[test]
fn overflow_rejection_preserves_reservations_and_drop_rolls_back() {
    let budget = Budget::new(usize::MAX).unwrap();
    let allocation = budget.reserve(usize::MAX - 1).unwrap();
    assert!(matches!(budget.reserve(2), Err(BudgetError::Capacity)));
    assert_eq!(budget.used(), usize::MAX - 1);
    let mut other = budget.reserve(1).unwrap();
    assert_eq!(other.resize(2), Err(BudgetError::Capacity));
    assert_eq!(other.bytes(), 1);
    assert_eq!(budget.used(), usize::MAX);
    drop(allocation);
    drop(other);
    assert_eq!(budget.used(), 0);
}

#[test]
fn concurrent_consumers_cannot_overbook_the_shared_limit() {
    use std::sync::{Arc, Barrier};

    let budget = Budget::new(7).unwrap();
    let start = Arc::new(Barrier::new(16));
    let reservations = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..16)
            .map(|_| {
                let consumer = budget.clone();
                let start = start.clone();
                scope.spawn(move || {
                    start.wait();
                    consumer.reserve(1)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(reservations.iter().filter(|r| r.is_ok()).count(), 7);
    assert_eq!(
        reservations
            .iter()
            .filter(|r| matches!(r, Err(BudgetError::Capacity)))
            .count(),
        9
    );
    assert_eq!(budget.used(), 7);
    drop(reservations);
    assert_eq!(budget.used(), 0);
}
#[test]
fn gpu_denial_identifies_the_budget_and_the_requested_capacity() {
    let gpu = Budget::gpu(100).unwrap();
    let existing = gpu.reserve(80).unwrap();
    let error = gpu.reserve(21).unwrap_err().to_string();
    assert!(
        error.contains("GPU")
            && error.contains("21")
            && error.contains("80")
            && error.contains("100"),
        "{error}"
    );
    drop(existing);
    assert!(gpu.reserve(21).is_ok());
}
