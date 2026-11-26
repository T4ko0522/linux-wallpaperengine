use std::num::NonZeroUsize;
use wallpaperengine_media::web::{ImagePool, SharedBudget};

#[test]
fn configured_image_counts_apply_to_new_pools_without_releasing_existing_storage() {
    let budget = SharedBudget::new(16 * 1024);
    for slots in [1, 2, 3, 5] {
        budget.set_image_slots(NonZeroUsize::new(slots).unwrap());
        let pool = ImagePool::new(64, budget.clone()).unwrap();
        assert_eq!(budget.used(), 64 * (slots + 1) + 64 * slots);
        drop(pool);
        assert_eq!(budget.used(), 0);
    }
    budget.set_image_slots(NonZeroUsize::new(3).unwrap());
    let existing = ImagePool::new(64, budget.clone()).unwrap();
    budget.set_image_slots(NonZeroUsize::new(1).unwrap());
    assert_eq!(budget.used(), 448);
    let next = ImagePool::new(64, budget.clone()).unwrap();
    assert_eq!(budget.used(), 448 + 192);
    drop(existing);
    assert_eq!(budget.used(), 192);
    drop(next);
    assert_eq!(budget.used(), 0);
}
