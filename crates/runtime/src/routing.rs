//! Production output ownership only. Serialize calls on the render event loop.
//! IDs are local backend correlation keys, not settings/request generations.
//! The adapter owns latest-request scheduling, byte budgets, first-frame readiness,
//! 300ms rendering/audio, Ledger begin_apply, persistence and terminal delivery.
//! Never feed a partial span into Transition as a whole-session replacement.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use wallpaperengine_protocol::OutputId;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
fn identity() -> Result<u64, RouteError> {
    NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| RouteError::Capacity)
}
/// A physical connection incarnation. Reconnecting the same name is a new value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutputConnection {
    name: OutputId,
    incarnation: u64,
}
impl OutputConnection {
    pub fn name(&self) -> &OutputId {
        &self.name
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RoutedSession(u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    InvalidOutputs,
    StaleConnection,
    Busy,
    Capacity,
    UnknownSession,
    WrongPhase,
    NotRetiring,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutePhase {
    Preparing,
    Ready,
    Applying,
    Active,
    Retiring,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChange {
    pub output: OutputConnection,
    pub previous: Option<RoutedSession>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyPlan {
    pub incoming: RoutedSession,
    /// Only these surfaces crossfade. All other surfaces continue unchanged.
    pub outputs: Vec<OutputChange>,
    /// Snapshot of siblings, not a command to destroy or mute their owner.
    pub retained: BTreeMap<RoutedSession, BTreeSet<OutputConnection>>,
}
struct Session {
    phase: RoutePhase,
    footprint: BTreeSet<OutputConnection>,
}
/// Retiring resources still count against the two-session limit by output name,
/// including after disconnect/reconnect. No resources are implicitly released.
#[derive(Default)]
pub struct Router {
    connected: BTreeMap<OutputId, OutputConnection>,
    owners: BTreeMap<OutputConnection, RoutedSession>,
    sessions: BTreeMap<RoutedSession, Session>,
}
impl Router {
    pub fn connect(&mut self, name: OutputId) -> Result<OutputConnection, RouteError> {
        if self.connected.contains_key(&name) {
            return Err(RouteError::Busy);
        }
        if self.connected.len() >= crate::settings::MAX_REQUEST_OUTPUTS {
            return Err(RouteError::Capacity);
        }
        let output = OutputConnection {
            name: name.clone(),
            incarnation: identity()?,
        };
        self.connected.insert(name, output.clone());
        Ok(output)
    }
    fn connected(&self, o: &OutputConnection) -> bool {
        self.connected.get(&o.name) == Some(o)
    }
    pub fn owner(&self, output: &OutputConnection) -> Option<RoutedSession> {
        self.owners.get(output).copied()
    }
    pub fn phase(&self, id: RoutedSession) -> Option<RoutePhase> {
        self.sessions.get(&id).map(|s| s.phase)
    }
    pub fn live_count(&self) -> usize {
        self.sessions.len()
    }
    pub fn retiring_sessions(&self) -> BTreeSet<RoutedSession> {
        self.sessions
            .iter()
            .filter(|(_, s)| s.phase == RoutePhase::Retiring)
            .map(|(&id, _)| id)
            .collect()
    }
    /// Stop completion barrier, including resources already retiring before a
    /// repeated stop. Names deliberately match across connection incarnations.
    /// After stop/disconnect, retain this set and wait for every real release ack;
    /// unrelated domains must not delay this operation's terminal notification.
    pub fn retiring_for(&self, outputs: &[OutputConnection]) -> BTreeSet<RoutedSession> {
        self.sessions
            .iter()
            .filter(|(_, s)| {
                s.phase == RoutePhase::Retiring
                    && s.footprint
                        .iter()
                        .any(|f| outputs.iter().any(|o| o.name == f.name))
            })
            .map(|(&id, _)| id)
            .collect()
    }
    /// Iterate once per session for animation/audio, never once per output.
    pub fn running_sessions(&self) -> BTreeSet<RoutedSession> {
        self.owners
            .values()
            .copied()
            .chain(
                self.sessions
                    .iter()
                    .filter(|(_, s)| s.phase == RoutePhase::Applying)
                    .map(|(&id, _)| id),
            )
            .collect()
    }
    pub fn owned_outputs(&self, id: RoutedSession) -> BTreeSet<OutputConnection> {
        self.owners
            .iter()
            .filter(|(_, owner)| **owner == id)
            .map(|(o, _)| o.clone())
            .collect()
    }
    /// Current per-output fade routing. Re-read each frame: retained siblings
    /// may themselves start or finish another fade after begin_apply.
    /// For audio, aggregate each session's per-output opacity by MAX and apply
    /// that gain once per session (then mute/volume); unchanged siblings contribute
    /// 1.0. Do not apply whole-session gain separately for each ApplyPlan.
    pub fn applying_plans(&self) -> Vec<ApplyPlan> {
        self.sessions
            .iter()
            .filter(|(_, s)| s.phase == RoutePhase::Applying)
            .map(|(&id, _)| self.plan(id))
            .collect()
    }
    fn plan(&self, id: RoutedSession) -> ApplyPlan {
        let s = &self.sessions[&id];
        let outputs: Vec<_> = s
            .footprint
            .iter()
            .map(|o| OutputChange {
                output: o.clone(),
                previous: self.owner(o),
            })
            .collect();
        let retained = outputs
            .iter()
            .filter_map(|o| o.previous)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|old| {
                (
                    old,
                    self.owned_outputs(old)
                        .difference(&s.footprint)
                        .cloned()
                        .collect(),
                )
            })
            .collect();
        ApplyPlan {
            incoming: id,
            outputs,
            retained,
        }
    }
    /// Reserve before allocating backend resources. Budget admission (CPU 2 GiB
    /// by default, GPU cap optional, including other purposes) is additionally required
    /// in the process-wide allocator. This API only enforces session occupancy.
    /// Preparation must be silent/invisible; failure requires fail + release ack.
    pub fn prepare(&mut self, outputs: &[OutputConnection]) -> Result<RoutedSession, RouteError> {
        if self.sessions.len() >= 2 * crate::settings::MAX_REQUEST_OUTPUTS {
            return Err(RouteError::Capacity);
        }
        if outputs.is_empty() || outputs.len() > crate::settings::MAX_REQUEST_OUTPUTS {
            return Err(RouteError::InvalidOutputs);
        }
        let set: BTreeSet<_> = outputs.iter().cloned().collect();
        if set.is_empty()
            || set.len() != outputs.len()
            || set.len() > crate::settings::MAX_REQUEST_OUTPUTS
        {
            return Err(RouteError::InvalidOutputs);
        }
        for o in &set {
            if !self.connected(o) {
                return Err(RouteError::StaleConnection);
            }
            if self.sessions.values().any(|s| {
                matches!(
                    s.phase,
                    RoutePhase::Preparing | RoutePhase::Ready | RoutePhase::Applying
                ) && s.footprint.contains(o)
            }) {
                return Err(RouteError::Busy);
            }
            if self.sessions.values().any(|s| {
                s.phase == RoutePhase::Retiring && s.footprint.iter().any(|f| f.name == o.name)
            }) || self
                .sessions
                .values()
                .filter(|s| s.footprint.iter().any(|f| f.name == o.name))
                .count()
                >= 2
            {
                return Err(RouteError::Capacity);
            }
        }
        let id = RoutedSession(identity()?);
        self.sessions.insert(
            id,
            Session {
                phase: RoutePhase::Preparing,
                footprint: set,
            },
        );
        Ok(id)
    }
    pub fn ready(&mut self, id: RoutedSession) -> Result<(), RouteError> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(RouteError::UnknownSession)?;
        if s.phase != RoutePhase::Preparing {
            return Err(RouteError::WrongPhase);
        }
        s.phase = RoutePhase::Ready;
        Ok(())
    }
    /// Check shared request currency and mark Ledger Applying immediately before
    /// this call, in the same serialized event. Backend executes this plan.
    pub fn begin_apply(&mut self, id: RoutedSession) -> Result<ApplyPlan, RouteError> {
        let s = self.sessions.get(&id).ok_or(RouteError::UnknownSession)?;
        if s.phase != RoutePhase::Ready {
            return Err(RouteError::WrongPhase);
        }
        let plan = self.plan(id);
        self.sessions.get_mut(&id).unwrap().phase = RoutePhase::Applying;
        Ok(plan)
    }
    /// Final frame was actually presented. Ownership moves atomically; poll
    /// retiring_sessions and stop those resources, then acknowledge released.
    pub fn presented(&mut self, id: RoutedSession) -> Result<(), RouteError> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(RouteError::UnknownSession)?;
        if s.phase != RoutePhase::Applying {
            return Err(RouteError::WrongPhase);
        }
        s.phase = RoutePhase::Active;
        for o in &s.footprint {
            self.owners.insert(o.clone(), id);
        }
        self.reconcile();
        Ok(())
    }
    fn reconcile(&mut self) {
        for (&id, s) in &mut self.sessions {
            if s.phase != RoutePhase::Active {
                continue;
            }
            let owned: BTreeSet<_> = self
                .owners
                .iter()
                .filter(|(_, v)| **v == id)
                .map(|(o, _)| o.clone())
                .collect();
            if owned.is_empty() {
                s.phase = RoutePhase::Retiring;
            } else {
                s.footprint = owned;
            }
        }
    }
    /// Preparation failure or failed fade. Backend must restore old surface
    /// mixes (and aggregate audio) before reporting terminal failure.
    pub fn fail(&mut self, id: RoutedSession) -> Result<(), RouteError> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(RouteError::UnknownSession)?;
        if !matches!(
            s.phase,
            RoutePhase::Preparing | RoutePhase::Ready | RoutePhase::Applying
        ) {
            return Err(RouteError::WrongPhase);
        }
        s.phase = RoutePhase::Retiring;
        Ok(())
    }
    /// Only an actual callback/worker/GPU/audio teardown acknowledgment may call
    /// this. An ID from another router or a stale duplicate cannot free resources.
    pub fn released(&mut self, id: RoutedSession) -> Result<(), RouteError> {
        if self.phase(id) != Some(RoutePhase::Retiring) {
            return Err(RouteError::NotRetiring);
        }
        self.sessions.remove(&id);
        Ok(())
    }
    /// Stop only the selected output ownership, without disconnecting surfaces.
    /// Any intersecting incoming span is aborted as a unit. Restore its other
    /// outputs before terminal delivery; poll retiring_sessions for teardown.
    /// Ledger apply marking and durable stopped intent belong to the adapter.
    pub fn stop(&mut self, outputs: &[OutputConnection]) -> Result<Vec<RoutedSession>, RouteError> {
        if outputs.is_empty() || outputs.len() > crate::settings::MAX_REQUEST_OUTPUTS {
            return Err(RouteError::InvalidOutputs);
        }
        if outputs.iter().any(|o| !self.connected(o)) {
            return Err(RouteError::StaleConnection);
        }
        let interrupted: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, s)| {
                matches!(
                    s.phase,
                    RoutePhase::Preparing | RoutePhase::Ready | RoutePhase::Applying
                ) && outputs.iter().any(|o| s.footprint.contains(o))
            })
            .map(|(&id, _)| id)
            .collect();
        for id in &interrupted {
            self.fail(*id)?;
        }
        for o in outputs {
            self.owners.remove(o);
        }
        self.reconcile();
        Ok(interrupted)
    }
    /// Disconnect never changes durable settings. Interrupted incoming spans are
    /// rolled back as a unit; existing connected siblings keep their old owner.
    /// Return interrupted IDs so the adapter can restore mixes/fail their ticket.
    pub fn disconnect(
        &mut self,
        output: &OutputConnection,
    ) -> Result<Vec<RoutedSession>, RouteError> {
        if !self.connected(output) {
            return Err(RouteError::StaleConnection);
        }
        let interrupted = self.stop(std::slice::from_ref(output))?;
        self.connected.remove(&output.name);
        Ok(interrupted)
    }
}
#[cfg(test)]
mod tests;
