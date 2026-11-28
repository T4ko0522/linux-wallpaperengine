use crate::budget::{Budget, BudgetError, Reservation};
use std::{
    borrow::Borrow,
    collections::{BTreeMap, HashMap},
    fmt,
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard},
};

pub(crate) struct Cache {
    inner: Arc<Inner>,
}

struct Inner {
    budget: Budget,
    state: Mutex<State>,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

struct State {
    entries: HashMap<Key, Entry>,
    unused: BTreeMap<u128, Key>,
    next_stamp: u128,
    unused_bytes: usize,
    unused_limit: usize,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key(Arc<String>);

impl Borrow<str> for Key {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

struct Entry {
    payload: Arc<Payload>,
    status: Status,
}

enum Status {
    Active { _reservation: Reservation },
    Unused { stamp: u128 },
}

struct Payload {
    key: Key,
    json: String,
    bytes: usize,
}

impl State {
    fn get(&mut self, key: &str, budget: &Budget) -> Result<Option<Arc<Payload>>, BudgetError> {
        let Some(entry) = self.entries.get_mut(key) else {
            return Ok(None);
        };
        if let Status::Unused { stamp } = entry.status {
            let reservation = budget.reserve(entry.payload.bytes)?;
            self.unused.remove(&stamp);
            self.unused_bytes -= entry.payload.bytes;
            entry.status = Status::Active {
                _reservation: reservation,
            };
        }
        Ok(Some(Arc::clone(&entry.payload)))
    }

    fn evict_until(&mut self, bytes: usize) {
        while self.unused_bytes > bytes || (bytes == 0 && !self.unused.is_empty()) {
            let (_, key) = self.unused.pop_first().expect("unused byte accounting");
            let entry = self.entries.remove(&key).expect("unused entry exists");
            self.unused_bytes -= entry.payload.bytes;
        }
    }

    fn release_last(&mut self, key: Key, bytes: usize) {
        if bytes > self.unused_limit || self.unused_limit == 0 {
            self.entries.remove(&key);
            if self.unused_limit == 0 && self.entries.is_empty() {
                self.entries.shrink_to_fit();
            }
            return;
        }
        self.evict_until(self.unused_limit - bytes);
        let stamp = self.next_stamp;
        self.next_stamp += 1;
        let entry = self.entries.get_mut(&key).expect("leased entry exists");
        entry.status = Status::Unused { stamp };
        self.unused.insert(stamp, key);
        self.unused_bytes += bytes;
    }
}

impl Cache {
    pub(crate) fn new(budget: Budget, unused_limit: usize) -> Self {
        Self {
            inner: Arc::new(Inner {
                budget,
                state: Mutex::new(State {
                    entries: HashMap::new(),
                    unused: BTreeMap::new(),
                    next_stamp: 0,
                    unused_bytes: 0,
                    unused_limit,
                }),
            }),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Result<Option<Lease>, BudgetError> {
        let payload = self.inner.state().get(key, &self.inner.budget)?;
        Ok(payload.map(|payload| self.lease(payload)))
    }

    /// Transfer an existing reservation to the cache. Each active entry
    /// accounts for JSON and key capacities once across all leases.
    pub(crate) fn insert_reserved(
        &self,
        key: String,
        json: String,
        reservation: Reservation,
    ) -> Result<Lease, BudgetError> {
        // Local drop order releases the caller's buffers before the charge.
        let (mut reservation, json, key) = (reservation, json, key);
        assert!(reservation.belongs_to(&self.inner.budget));
        let mut state = self.inner.state();
        if state.entries.contains_key(key.as_str()) {
            drop(json);
            drop(reservation);
            let payload = state
                .get(&key, &self.inner.budget)?
                .expect("existing entry is locked");
            return Ok(self.lease(payload));
        }
        let bytes = json
            .capacity()
            .checked_add(key.capacity())
            .ok_or(BudgetError::Capacity)?;
        reservation.resize(bytes)?;
        let key = Key(Arc::new(key));
        let payload = Arc::new(Payload {
            key: key.clone(),
            json,
            bytes,
        });
        state.entries.insert(
            key,
            Entry {
                payload: Arc::clone(&payload),
                status: Status::Active {
                    _reservation: reservation,
                },
            },
        );
        Ok(self.lease(payload))
    }

    pub(crate) fn set_limit(&self, limit: usize) {
        let mut state = self.inner.state();
        let previous = std::mem::replace(&mut state.unused_limit, limit);
        if limit < previous {
            state.evict_until(limit);
            // Removing entries does not return the map's backing allocation.
            state.entries.shrink_to_fit();
            if state.unused.is_empty() {
                state.unused.clear();
            }
        }
    }

    pub(crate) fn unused_bytes(&self) -> usize {
        self.inner.state().unused_bytes
    }

    fn lease(&self, payload: Arc<Payload>) -> Lease {
        Lease {
            inner: Arc::clone(&self.inner),
            payload: Some(payload),
        }
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        self.set_limit(0);
    }
}

/// A reference to immutable conversion JSON. Clones share the data and its
/// active budget reservation until the final reference is dropped.
#[derive(Clone)]
pub struct Lease {
    inner: Arc<Inner>,
    payload: Option<Arc<Payload>>,
}

impl fmt::Debug for Lease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let payload = self.payload.as_ref().expect("live lease");
        formatter
            .debug_struct("Lease")
            .field("key", &payload.key)
            .field("bytes", &payload.bytes)
            .finish()
    }
}

impl Deref for Lease {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.payload.as_ref().expect("live lease").json
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let payload = self.payload.take().expect("live lease");
        let mut state = self.inner.state();
        // The cache itself owns one reference. Once this is the sole lease,
        // another lease can only be made by a lookup under this same lock.
        if Arc::strong_count(&payload) == 2 {
            let key = payload.key.clone();
            let bytes = payload.bytes;
            drop(payload);
            state.release_last(key, bytes);
        } else {
            drop(payload);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Budget;

    #[test]
    fn shared_lease_moves_between_active_and_unused_without_double_charge() {
        let budget = Budget::new(64).unwrap();
        let cache = Cache::new(budget.clone(), 32);
        let mut json = String::with_capacity(20);
        json.push_str("payload");
        let first = cache
            .insert_reserved("key".into(), json, budget.reserve(20).unwrap())
            .unwrap();
        let shared = cache.get("key").unwrap().unwrap();
        let clone = first.clone();
        assert_eq!(budget.used(), 23);
        assert_eq!(cache.unused_bytes(), 0);
        assert_eq!(first.as_ptr(), shared.as_ptr());
        drop(first);
        drop(clone);
        assert_eq!(&*shared, "payload");
        assert_eq!(budget.used(), 23);
        drop(shared);
        assert_eq!(budget.used(), 0);
        assert_eq!(cache.unused_bytes(), 23);

        let restored = cache.get("key").unwrap().unwrap();
        assert_eq!(&*restored, "payload");
        assert_eq!(budget.used(), 23);
        assert_eq!(cache.unused_bytes(), 0);
    }

    fn add(cache: &Cache, budget: &Budget, key: &str) -> Lease {
        let json = "body".to_owned();
        cache
            .insert_reserved(key.to_owned(), json, budget.reserve(4).unwrap())
            .unwrap()
    }

    #[test]
    fn unused_lru_respects_recent_hits_and_lower_limit_preserves_active_data() {
        let budget = Budget::new(64).unwrap();
        let cache = Cache::new(budget.clone(), 10);
        drop(add(&cache, &budget, "a"));
        drop(add(&cache, &budget, "b"));
        drop(cache.get("a").unwrap().unwrap());
        drop(add(&cache, &budget, "c"));
        assert!(cache.get("b").unwrap().is_none());

        let live = cache.get("a").unwrap().unwrap();
        cache.set_limit(0);
        assert_eq!(cache.unused_bytes(), 0);
        assert!(cache.get("c").unwrap().is_none());
        assert_eq!(&*live, "body");
        assert_eq!(budget.used(), 5);
        drop(live);
        assert_eq!(budget.used(), 0);
        assert!(cache.get("a").unwrap().is_none());
    }

    #[test]
    fn disabling_cache_returns_the_storage_for_evicted_entries() {
        let budget = Budget::default();
        let cache = Cache::new(budget.clone(), 1024 * 1024);
        let live = add(&cache, &budget, "live");
        for i in 0..4096 {
            drop(add(&cache, &budget, &format!("entry-{i}")));
        }

        cache.set_limit(0);
        assert_eq!(cache.unused_bytes(), 0);
        assert_eq!(&*live, "body");
        assert!(cache.inner.state().entries.capacity() <= 8);

        drop(live);
        assert_eq!(budget.used(), 0);
        assert_eq!(cache.inner.state().entries.capacity(), 0);
    }

    #[test]
    fn promotion_failure_leaves_unused_payload_available() {
        let budget = Budget::new(64).unwrap();
        let cache = Cache::new(budget.clone(), 64);
        drop(add(&cache, &budget, "a"));
        let competing_consumer = budget.reserve(60).unwrap();
        assert!(matches!(cache.get("a"), Err(BudgetError::Capacity)));
        assert_eq!(cache.unused_bytes(), 5);
        assert_eq!(budget.used(), 60);

        drop(competing_consumer);
        assert_eq!(&*cache.get("a").unwrap().unwrap(), "body");
    }

    #[test]
    fn failed_admission_releases_the_transferred_reservation() {
        let budget = Budget::new(4).unwrap();
        let cache = Cache::new(budget.clone(), 64);
        let result = cache.insert_reserved(
            "a".to_owned(),
            "body".to_owned(),
            budget.reserve(4).unwrap(),
        );
        assert!(matches!(result, Err(BudgetError::Capacity)));
        assert_eq!(budget.used(), 0);
        assert!(cache.get("a").unwrap().is_none());
    }

    #[test]
    fn concurrent_last_release_and_reacquisition_keep_one_reservation() {
        let budget = Budget::new(5).unwrap();
        let cache = Cache::new(budget.clone(), 5);
        let first = add(&cache, &budget, "a");
        let second = first.clone();
        std::thread::scope(|scope| {
            scope.spawn(|| drop(first));
            scope.spawn(|| drop(second));
            for _ in 0..256 {
                let next = cache.get("a").unwrap().unwrap();
                assert_eq!(&*next, "body");
                assert_eq!(budget.used(), 5);
            }
        });
        assert_eq!(budget.used(), 0);
        assert_eq!(cache.unused_bytes(), 5);
    }

    #[test]
    fn lease_keeps_active_payload_and_charge_after_cache_owner_is_dropped() {
        let budget = Budget::new(10).unwrap();
        let cache = Cache::new(budget.clone(), 10);
        let live = add(&cache, &budget, "a");
        drop(add(&cache, &budget, "b"));
        drop(cache);
        assert_eq!(&*live, "body");
        assert_eq!(budget.used(), 5);
        drop(live);
        assert_eq!(budget.used(), 0);
    }
}
