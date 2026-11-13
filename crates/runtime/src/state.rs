use crate::Limits;
use std::collections::{BTreeMap, VecDeque};
use wallpaperengine_protocol::*;

use std::sync::Arc;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Subscription(u64);
#[derive(Debug, Clone)]
pub enum StateNotification {
    Changed {
        previous: StateCursor,
        snapshot: Arc<Snapshot>,
    },
    ResyncRequired {
        boot_id: BootId,
        reason: ResyncReason,
    },
}
struct Subscriber {
    revision: Revision,
    overflowed: bool,
}
/// One bounded ring shared by all readers. Writers never await a reader or call
/// its socket. Snapshot + registration/resync are atomic under the owner's
/// exclusive access, preventing the query-then-subscribe gap.
pub struct StateHub {
    snapshot: Arc<Snapshot>,
    changes: VecDeque<Arc<Snapshot>>,
    subscribers: BTreeMap<Subscription, Subscriber>,
    next_subscriber: u64,
    limits: Limits,
}
impl StateHub {
    pub fn new(boot_id: BootId, limits: Limits) -> Self {
        Self {
            snapshot: Arc::new(Snapshot {
                cursor: StateCursor {
                    boot_id,
                    revision: Revision(0),
                },
                config_generation: ConfigGeneration(0),
                outputs: vec![],
                sessions: vec![],
            }),
            changes: VecDeque::new(),
            subscribers: BTreeMap::new(),
            next_subscriber: 0,
            limits,
        }
    }
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.clone()
    }
    pub fn subscribe(&mut self) -> Result<(Arc<Snapshot>, Subscription), ErrorCode> {
        if self.subscribers.len() >= self.limits.subscribers {
            return Err(ErrorCode::CapacityExceeded);
        }
        self.next_subscriber = self
            .next_subscriber
            .checked_add(1)
            .ok_or(ErrorCode::ResourceExhausted)?;
        let id = Subscription(self.next_subscriber);
        self.subscribers.insert(
            id,
            Subscriber {
                revision: self.snapshot.cursor.revision,
                overflowed: false,
            },
        );
        Ok((self.snapshot(), id))
    }
    pub fn unsubscribe(&mut self, id: Subscription) {
        self.subscribers.remove(&id);
    }
    pub fn resync(&mut self, id: Subscription) -> Result<Arc<Snapshot>, ErrorCode> {
        let sub = self.subscribers.get_mut(&id).ok_or(ErrorCode::NotFound)?;
        sub.revision = self.snapshot.cursor.revision;
        sub.overflowed = false;
        Ok(self.snapshot())
    }
    pub fn publish(
        &mut self,
        config_generation: ConfigGeneration,
        outputs: Vec<OutputState>,
        sessions: Vec<SessionState>,
    ) -> Result<(), ErrorCode> {
        let previous = self.snapshot.cursor.clone();
        let revision = Revision(
            previous
                .revision
                .0
                .checked_add(1)
                .ok_or(ErrorCode::ResourceExhausted)?,
        );
        let snapshot = Snapshot {
            cursor: StateCursor {
                boot_id: previous.boot_id.clone(),
                revision,
            },
            config_generation,
            outputs,
            sessions,
        };
        let message = validate(Message::StateChanged {
            previous,
            snapshot: snapshot.clone(),
        })
        .map_err(|_| ErrorCode::InvalidMessage)?;
        encode(&message).map_err(|_| ErrorCode::ResourceExhausted)?;
        self.snapshot = Arc::new(snapshot);
        self.changes.push_back(self.snapshot());
        while self.changes.len() > self.limits.notifications {
            self.changes.pop_front();
        }
        Ok(())
    }
    pub fn poll(&mut self, id: Subscription) -> Option<StateNotification> {
        let sub = self.subscribers.get_mut(&id)?;
        if sub.overflowed || sub.revision == self.snapshot.cursor.revision {
            return None;
        }
        let wanted = sub.revision.0.checked_add(1)?;
        let Some(snapshot) = self.changes.iter().find(|s| s.cursor.revision.0 == wanted) else {
            sub.overflowed = true;
            return Some(StateNotification::ResyncRequired {
                boot_id: self.snapshot.cursor.boot_id.clone(),
                reason: ResyncReason::NotificationOverflow,
            });
        };
        let previous = StateCursor {
            boot_id: snapshot.cursor.boot_id.clone(),
            revision: sub.revision,
        };
        sub.revision = snapshot.cursor.revision;
        Some(StateNotification::Changed {
            previous,
            snapshot: snapshot.clone(),
        })
    }
}
