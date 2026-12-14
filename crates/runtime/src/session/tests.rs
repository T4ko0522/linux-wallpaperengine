use super::*;
use std::{cell::Cell, rc::Rc};
use wallpaperengine_protocol::BootTimeMs;
#[derive(Clone)]
struct Clock(Rc<Cell<u64>>);
impl MonotonicClock for Clock {
    fn now(&self) -> BootTimeMs {
        BootTimeMs(self.0.get())
    }
}
fn setup() -> (Transition<u64, Clock>, Clock) {
    let clock = Clock(Rc::new(Cell::new(0)));
    (Transition::new(clock.clone()), clock)
}
fn request(n: u64) -> Request<u64> {
    Request {
        ticket: n,
        generation: AttemptGeneration(n),
        persistence: Persistence::Save,
    }
}
fn prepare(core: &mut Transition<u64, Clock>, n: u64) -> SessionLease {
    let actions = core.replace(request(n)).unwrap();
    actions
        .into_iter()
        .find_map(|a| {
            if let Action::Prepare { lease, .. } = a {
                Some(lease)
            } else {
                None
            }
        })
        .unwrap()
}
#[test]
fn first_frame_then_shared_300ms_envelope_then_save_ack() {
    let (mut core, clock) = setup();
    let lease = prepare(&mut core, 1);
    assert_eq!(
        core.mix(lease.id()),
        Some(Mix {
            opacity: 0.0,
            gain: 0.0
        })
    );
    clock.0.set(1000);
    assert!(core.tick().is_empty());
    core.first_frame(&lease);
    assert_eq!(core.lifecycle(lease.id()), Some(Lifecycle::Ready));
    core.begin_fade(&lease, true);
    clock.0.set(1150);
    core.tick();
    assert_eq!(
        core.mix(lease.id()),
        Some(Mix {
            opacity: 0.5,
            gain: 0.5
        })
    );
    clock.0.set(1300);
    let actions = core.tick();
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    let actions = core.presented(&lease);
    assert!(!actions.iter().any(|a| matches!(a, Action::Terminal { .. })));
    let token = actions
        .into_iter()
        .find_map(|a| {
            if let Action::Persist { token } = a {
                Some(token)
            } else {
                None
            }
        })
        .unwrap();
    assert!(has_terminal(
        &core.saved(token, SaveResult::Saved),
        1,
        Outcome::Success
    ));
}
fn save_token(actions: Vec<Action<u64>>) -> SaveToken {
    actions
        .into_iter()
        .find_map(|a| {
            if let Action::Persist { token } = a {
                Some(token)
            } else {
                None
            }
        })
        .unwrap()
}
fn running(core: &mut Transition<u64, Clock>, clock: &Clock, n: u64) -> SessionLease {
    let lease = prepare(core, n);
    assert!(core.first_frame(&lease));
    core.begin_fade(&lease, true);
    clock.0.set(clock.0.get() + 300);
    core.tick();
    let token = save_token(core.presented(&lease));
    core.saved(token, SaveResult::Saved);
    lease
}
fn has_terminal(actions: &[Action<u64>], ticket: u64, expected: Outcome) -> bool {
    actions.iter().any(|a| matches!(a, Action::Terminal { ticket: t, outcome } if *t == ticket && *outcome == expected))
}
#[test]
fn configured_fade_is_shared_and_changes_only_at_the_next_transition() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    core.set_fade_ms(1000);
    let next = prepare(&mut core, 2);
    assert!(core.first_frame(&next));
    core.begin_fade(&next, true);
    let started = clock.0.get();

    core.set_fade_ms(0);
    clock.0.set(started + 500);
    assert!(
        !core
            .tick()
            .iter()
            .any(|a| matches!(a, Action::Present { .. }))
    );
    for lease in [&old, &next] {
        assert_eq!(
            core.mix(lease.id()),
            Some(Mix {
                opacity: 0.5,
                gain: 0.5
            })
        );
    }
    clock.0.set(started + 1000);
    assert!(
        core.tick()
            .iter()
            .any(|a| matches!(a, Action::Present { session } if *session == next.id()))
    );
    assert!(core.presented(&next).iter().any(|a| matches!(
        a, Action::Stop { session } if *session == old.id()
    )));
    let token = save_token(core.released(old).unwrap());
    core.saved(token, SaveResult::Saved);

    let immediate = prepare(&mut core, 3);
    assert!(core.first_frame(&immediate));
    assert!(core.begin_fade(&immediate, true).iter().any(|a| matches!(
        a, Action::Present { session } if *session == immediate.id()
    )));
    assert_eq!(core.mix(next.id()).unwrap().opacity, 0.0);
    assert_eq!(core.mix(immediate.id()).unwrap().opacity, 1.0);
}

#[test]
fn replacement_keeps_old_frame_and_only_latest_after_cleanup() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let a = prepare(&mut core, 2);
    let actions = core.replace(request(3)).unwrap();
    assert!(!has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert_eq!(core.live_count(), 2);
    assert!(!core.first_frame(&a));
    let actions = core.replace(request(4)).unwrap();
    assert!(has_terminal(
        &actions,
        3,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert_eq!(core.mix(old.id()).unwrap().opacity, 1.0);
    let actions = core.released(a).unwrap();
    assert!(has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::Prepare {
            generation: AttemptGeneration(4),
            ..
        }
    )));
    assert_eq!(core.live_count(), 2);
}
#[test]
fn superseded_fade_finishes_visually_without_saving_and_failed_successor_keeps_it() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare(&mut core, 2);
    core.first_frame(&next);
    core.begin_fade(&next, true);
    clock.0.set(450);
    core.tick();
    assert_eq!(
        core.mix(old.id()).unwrap(),
        Mix {
            opacity: 0.5,
            gain: 0.5
        }
    );
    assert!(core.replace(request(3)).unwrap().is_empty());
    assert!(has_terminal(
        &core.replace(request(4)).unwrap(),
        3,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    clock.0.set(600);
    core.tick();
    let actions = core.presented(&next);
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::Prepare { .. } | Action::Persist { .. }))
    );
    let actions = core.released(old).unwrap();
    assert!(has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    let pending = actions
        .into_iter()
        .find_map(|a| {
            if let Action::Prepare { lease, .. } = a {
                Some(lease)
            } else {
                None
            }
        })
        .unwrap();
    core.failed(&pending);
    assert!(has_terminal(
        &core.released(pending).unwrap(),
        4,
        Outcome::Failed
    ));
    assert_eq!(core.displayed(), Some(AttemptGeneration(2)));
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert_eq!(core.mix(next.id()).unwrap().gain, 1.0);
    assert!(core.unsaved());
}
#[test]
fn mute_pause_and_failure_restore_old_without_unmuting() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare(&mut core, 2);
    core.first_frame(&next);
    core.begin_fade(&next, true);
    clock.0.set(450);
    core.set_paused(true);
    clock.0.set(1450);
    core.tick();
    assert_eq!(
        core.mix(next.id()).unwrap(),
        Mix {
            opacity: 0.5,
            gain: 0.0
        }
    );
    core.set_paused(false);
    core.set_muted(true);
    core.failed(&next);
    assert_eq!(
        core.mix(old.id()).unwrap(),
        Mix {
            opacity: 1.0,
            gain: 0.0
        }
    );
    assert!(has_terminal(
        &core.released(next).unwrap(),
        2,
        Outcome::Failed
    ));
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
}
#[test]
fn stop_at_boundary_waits_for_both_releases_then_save_and_never_revives() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare(&mut core, 2);
    core.first_frame(&next);
    core.begin_fade(&next, true);
    core.replace(request(3)).unwrap();
    clock.0.set(600);
    let actions = core.stop(request(4)).unwrap();
    assert!(has_terminal(
        &actions,
        3,
        Outcome::Cancelled(CancellationReason::Stopped)
    ));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    assert!(core.tick().is_empty());
    assert!(!core.first_frame(&next));
    assert!(
        !core
            .released(old)
            .unwrap()
            .iter()
            .any(|a| matches!(a, Action::Persist { .. }))
    );
    let actions = core.released(next).unwrap();
    assert!(has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    let token = save_token(actions);
    assert!(has_terminal(
        &core.saved(token, SaveResult::Failed),
        4,
        Outcome::AppliedNotSaved
    ));
    assert_eq!(core.live_count(), 0);
    assert!(!core.reconnect());
}
#[test]
fn explicit_cancel_rejected_after_apply_and_cleanup_before_terminal() {
    let (mut core, _) = setup();
    let first = prepare(&mut core, 1);
    assert!(!has_terminal(
        &core.cancel(AttemptGeneration(1)).unwrap(),
        1,
        Outcome::Cancelled(CancellationReason::Requested)
    ));
    assert!(has_terminal(
        &core.released(first).unwrap(),
        1,
        Outcome::Cancelled(CancellationReason::Requested)
    ));
    let second = prepare(&mut core, 2);
    core.first_frame(&second);
    core.begin_fade(&second, true);
    assert_eq!(
        core.cancel(AttemptGeneration(2)).unwrap_err(),
        Rejection::ApplyStarted
    );
}
#[test]
fn save_failure_retry_uses_new_ack_and_stale_save_cannot_complete_latest() {
    let (mut core, clock) = setup();
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(300);
    core.tick();
    let token = save_token(core.presented(&lease));
    assert!(has_terminal(
        &core.saved(token, SaveResult::Failed),
        1,
        Outcome::AppliedNotSaved
    ));
    assert!(core.unsaved());
    let retry = save_token(core.retry_save(10, AttemptGeneration(1)).unwrap());
    let actions = core.replace(request(2)).unwrap();
    assert!(!has_terminal(
        &actions,
        10,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert!(has_terminal(
        &core.saved(retry, SaveResult::Saved),
        10,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert_eq!(
        core.retry_save(11, AttemptGeneration(1)).unwrap_err().0,
        Rejection::Stale
    );
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
}
#[test]
fn outputs_lost_releases_then_reconnect_requires_fresh_generation() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    core.outputs_lost();
    assert!(!core.reconnect());
    core.released(old).unwrap();
    assert!(core.reconnect());
    assert_eq!(core.replace(request(1)).unwrap_err().0, Rejection::Stale);
    let fresh = prepare(&mut core, 2);
    assert_eq!(core.lifecycle(fresh.id()), Some(Lifecycle::Loading));
    assert_eq!(core.mix(fresh.id()).unwrap().gain, 0.0);
}
#[test]
fn released_before_stop_is_rejected_without_losing_lease() {
    let (mut core, _) = setup();
    let lease = prepare(&mut core, 1);
    let lease = core.released(lease).unwrap_err();
    core.cancel(AttemptGeneration(1)).unwrap();
    assert!(has_terminal(
        &core.released(lease).unwrap(),
        1,
        Outcome::Cancelled(CancellationReason::Requested)
    ));
}
#[test]
fn later_switch_queues_while_stop_cleanup_is_pending() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    core.stop(request(2)).unwrap();
    let actions = core.replace(request(3)).unwrap();
    assert!(!has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert!(!actions.iter().any(|a| matches!(a, Action::Prepare { .. })));
    let actions = core.released(old).unwrap();
    assert!(actions.iter().any(|a| matches!(
        a,
        Action::Prepare {
            generation: AttemptGeneration(3),
            ..
        }
    )));
}
#[test]
fn paused_first_frame_starts_backend_paused() {
    let (mut core, _) = setup();
    core.set_paused(true);
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    let actions = core.begin_fade(&lease, true);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Pause { paused: true, .. }))
    );
}
#[test]
fn in_flight_save_survives_output_loss_and_records_actual_saved_assignment() {
    let (mut core, clock) = setup();
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(300);
    core.tick();
    let token = save_token(core.presented(&lease));
    let actions = core.outputs_lost();
    assert!(!has_terminal(
        &actions,
        1,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert!(core.saved(token, SaveResult::Saved).is_empty());
    core.released(lease).unwrap();
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
}
#[test]
fn current_failure_while_old_cleanup_pending_cannot_report_success() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare(&mut core, 2);
    core.first_frame(&next);
    core.begin_fade(&next, true);
    clock.0.set(600);
    core.tick();
    core.presented(&next);
    core.failed(&next);
    let actions = core.released(old).unwrap();
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    assert!(has_terminal(
        &core.released(next).unwrap(),
        2,
        Outcome::Failed
    ));
}
#[test]
fn spans_conflict_by_intersection_and_keep_unaffected_outputs() {
    use wallpaperengine_protocol::OutputId;
    let a = OutputId::new("A").unwrap();
    let b = OutputId::new("B").unwrap();
    let c = OutputId::new("C").unwrap();
    let span = Target::span([a.clone(), b.clone(), a.clone()]).unwrap();
    assert!(span.conflicts(&Target::Screen(a.clone())));
    assert!(!span.conflicts(&Target::Screen(c)));
    assert_eq!(
        span.remaining_outputs(&Target::Screen(a)),
        [b].into_iter().collect()
    );
    assert!(!Target::Window(1).conflicts(&Target::Capture(1)));
    assert!(
        !Target::Preview {
            connection: 1,
            view: 2
        }
        .conflicts(&Target::Preview {
            connection: 2,
            view: 2
        })
    );
    assert!(Target::Capture(1).initially_muted());
}
#[test]
fn disjoint_sessions_progress_without_waiting_for_other_cleanup() {
    let (mut a, clock) = setup();
    let mut b = Transition::new(clock.clone());
    let a_lease = prepare(&mut a, 1);
    a.cancel(AttemptGeneration(1)).unwrap();
    let b_lease = running(&mut b, &clock, 1);
    assert_eq!(a.live_count(), 1);
    assert_eq!(b.mix(b_lease.id()).unwrap().opacity, 1.0);
    assert!(!b.first_frame(&a_lease));
    let a_lease = b.released(a_lease).unwrap_err();
    a.released(a_lease).unwrap();
}
#[test]
fn failed_preparation_can_be_explicitly_cancelled_during_cleanup() {
    let (mut core, _) = setup();
    let lease = prepare(&mut core, 1);
    core.failed(&lease);
    core.cancel(AttemptGeneration(1)).unwrap();
    assert!(has_terminal(
        &core.released(lease).unwrap(),
        1,
        Outcome::Cancelled(CancellationReason::Requested)
    ));
}
#[test]
fn failed_final_present_restores_old_and_does_not_save() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let new = prepare(&mut core, 2);
    core.first_frame(&new);
    core.begin_fade(&new, true);
    clock.0.set(600);
    let actions = core.tick();
    assert!(actions.iter().any(|a| matches!(a, Action::Present { .. })));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    core.failed(&new);
    assert!(core.presented(&new).is_empty());
    assert_eq!(core.mix(old.id()).unwrap().opacity, 1.0);
    assert_eq!(core.mix(old.id()).unwrap().gain, 1.0);
}
#[test]
fn superseded_stop_waits_for_resource_ack_before_terminal() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    core.stop(request(2)).unwrap();
    let actions = core.replace(request(3)).unwrap();
    assert!(!has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert!(has_terminal(
        &core.released(old).unwrap(),
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
}
#[test]
fn later_stop_defers_previous_stop_terminal_until_cleanup() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    core.stop(request(2)).unwrap();
    let actions = core.stop(request(3)).unwrap();
    assert!(!has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
    assert!(has_terminal(
        &core.released(old).unwrap(),
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
}
#[test]
fn failed_resume_does_not_clear_explicit_stop_intent() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    core.stop(request(2)).unwrap();
    let token = save_token(core.released(old).unwrap());
    core.saved(token, SaveResult::Saved);
    let resume = prepare(&mut core, 3);
    core.failed(&resume);
    core.released(resume).unwrap();
    core.outputs_lost();
    assert!(!core.reconnect());
}
#[test]
fn save_retry_after_disconnect_persists_original_applied_assignment() {
    let (mut core, clock) = setup();
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(300);
    core.tick();
    let token = save_token(core.presented(&lease));
    core.saved(token, SaveResult::Failed);
    core.outputs_lost();
    core.released(lease).unwrap();
    let retry = save_token(core.retry_save(10, AttemptGeneration(1)).unwrap());
    assert!(has_terminal(
        &core.saved(retry, SaveResult::Saved),
        10,
        Outcome::Success
    ));
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert_eq!(core.displayed(), None);
}
#[test]
fn cancel_after_failed_apply_still_rejects_and_preserves_failure() {
    let (mut core, _) = setup();
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    core.failed(&lease);
    assert_eq!(
        core.cancel(AttemptGeneration(1)).unwrap_err(),
        Rejection::ApplyStarted
    );
    assert!(has_terminal(
        &core.released(lease).unwrap(),
        1,
        Outcome::Failed
    ));
}
#[test]
fn old_save_ack_cannot_overwrite_newer_observed_shared_assignment() {
    let (mut core, clock) = setup();
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(300);
    core.tick();
    let token = save_token(core.presented(&lease));
    let actions = core
        .replace(Request {
            ticket: 2,
            generation: AttemptGeneration(2),
            persistence: follow(2, PlaybackIntent::Playing),
        })
        .unwrap();
    let follow = actions
        .into_iter()
        .find_map(|a| {
            if let Action::Prepare { lease, .. } = a {
                Some(lease)
            } else {
                None
            }
        })
        .unwrap();
    core.saved(token, SaveResult::Saved);
    core.failed(&follow);
    core.released(follow).unwrap();
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(2)));
    assert_eq!(core.displayed(), Some(AttemptGeneration(1)));
    assert!(core.unsaved());
    assert!(core.tick().is_empty());
}
#[test]
fn budget_denial_never_stops_old_session_or_starts_serial_fallback() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let rejected = prepare(&mut core, 2);
    let actions = core.failed(&rejected);
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::Stop {session} if *session == old.id()))
    );
    let actions = core.released(rejected).unwrap();
    assert!(has_terminal(&actions, 2, Outcome::Failed));
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::Prepare { .. } | Action::Persist { .. }))
    );
    assert_eq!(
        core.mix(old.id()).unwrap(),
        Mix {
            opacity: 1.0,
            gain: 1.0
        }
    );
}
#[test]
fn paused_time_does_not_count_towards_remaining_fade() {
    let (mut core, clock) = setup();
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(150);
    core.set_paused(true);
    clock.0.set(1150);
    core.set_paused(false);
    clock.0.set(1299);
    assert!(
        !core
            .tick()
            .iter()
            .any(|a| matches!(a, Action::Present { .. }))
    );
    clock.0.set(1300);
    assert!(
        core.tick()
            .iter()
            .any(|a| matches!(a, Action::Present { .. }))
    );
}
#[test]
fn stale_generation_check_never_begins_fade() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare(&mut core, 2);
    core.first_frame(&next);
    core.begin_fade(&next, false);
    clock.0.set(900);
    assert!(core.tick().is_empty());
    assert_eq!(core.mix(old.id()).unwrap().gain, 1.0);
    assert!(has_terminal(
        &core.released(next).unwrap(),
        2,
        Outcome::Cancelled(CancellationReason::Superseded)
    ));
}
#[test]
fn controlled_backend_never_owns_three_sessions_during_replacement_burst() {
    use std::collections::BTreeMap;
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let mut backend = BTreeMap::from([(old.id(), old)]);
    let first = prepare(&mut core, 2);
    backend.insert(first.id(), first);
    let mut stopped = None;
    for n in 3..100 {
        let actions = core.replace(request(n)).unwrap();
        for action in actions {
            match action {
                Action::Stop { session } => {
                    assert!(backend.contains_key(&session));
                    stopped = Some(session);
                }
                Action::Prepare { lease, .. } => {
                    assert!(backend.insert(lease.id(), lease).is_none());
                }
                _ => {}
            }
        }
        assert_eq!(backend.len(), 2);
    }
    let actions = core
        .released(backend.remove(&stopped.unwrap()).unwrap())
        .unwrap();
    for action in actions {
        if let Action::Prepare { lease, generation } = action {
            assert_eq!(generation, AttemptGeneration(99));
            assert!(backend.insert(lease.id(), lease).is_none());
        }
    }
    assert_eq!(backend.len(), 2);
    assert_eq!(core.live_count(), backend.len());
}
#[test]
fn observed_shared_stop_survives_replacement_and_old_save_ack() {
    let (mut core, clock) = setup();
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(300);
    core.tick();
    let old_save = save_token(core.presented(&lease));
    core.stop(Request {
        ticket: 2,
        generation: AttemptGeneration(2),
        persistence: follow(2, PlaybackIntent::Stopped),
    })
    .unwrap();
    core.replace(request(3)).unwrap();
    core.saved(old_save, SaveResult::Saved);
    let actions = core.released(lease).unwrap();
    let new = actions
        .into_iter()
        .find_map(|a| {
            if let Action::Prepare { lease, .. } = a {
                Some(lease)
            } else {
                None
            }
        })
        .unwrap();
    core.failed(&new);
    core.released(new).unwrap();
    assert_eq!(core.saved_generation(), None);
}
#[test]
fn failed_shared_playing_follow_can_retry_on_reconnect_after_local_stop() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    core.stop(request(2)).unwrap();
    let token = save_token(core.released(old).unwrap());
    core.saved(token, SaveResult::Saved);
    let actions = core
        .replace(Request {
            ticket: 3,
            generation: AttemptGeneration(3),
            persistence: follow(3, PlaybackIntent::Playing),
        })
        .unwrap();
    let follow = actions
        .into_iter()
        .find_map(|a| match a {
            Action::Prepare { lease, .. } => Some(lease),
            _ => None,
        })
        .unwrap();
    core.failed(&follow);
    core.released(follow).unwrap();
    core.outputs_lost();
    assert!(core.reconnect());
}

fn snapshot(generation: u64, intent: PlaybackIntent) -> SavedPlayback {
    SavedPlayback {
        generation: ConfigGeneration(generation),
        request_generation: wallpaperengine_protocol::RequestGeneration(1),
        assignment: None,
        intent,
    }
}
fn follow(generation: u64, intent: PlaybackIntent) -> Persistence {
    Persistence::Follow(Box::new(snapshot(generation, intent)))
}

#[test]
fn failed_playlist_advance_keeps_the_old_display_saved() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let actions = core
        .replace(Request {
            ticket: 2,
            generation: AttemptGeneration(2),
            persistence: Persistence::Advance(Box::new(snapshot(1, PlaybackIntent::Playing))),
        })
        .unwrap();
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert!(!core.unsaved());
    let next = actions
        .into_iter()
        .find_map(|action| match action {
            Action::Prepare { lease, .. } => Some(lease),
            _ => None,
        })
        .unwrap();
    core.failed(&next);
    let actions = core.released(next).unwrap();
    assert!(has_terminal(&actions, 2, Outcome::Failed));
    assert_eq!(core.mix(old.id()).unwrap().opacity, 1.0);
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert_eq!(core.displayed(), Some(AttemptGeneration(1)));
    assert!(!core.unsaved());
}

fn prepare_playlist_advance(core: &mut Transition<u64, Clock>, n: u64) -> SessionLease {
    core.replace(Request {
        ticket: n,
        generation: AttemptGeneration(n),
        persistence: Persistence::Advance(Box::new(snapshot(1, PlaybackIntent::Playing))),
    })
    .unwrap()
    .into_iter()
    .find_map(|action| match action {
        Action::Prepare { lease, .. } => Some(lease),
        _ => None,
    })
    .unwrap()
}

#[test]
fn volatile_initial_content_succeeds_only_after_final_presentation_without_save() {
    let (mut core, clock) = setup();
    let actions = core
        .replace(Request {
            ticket: 1,
            generation: AttemptGeneration(1),
            persistence: Persistence::Volatile,
        })
        .unwrap();
    let lease = actions
        .into_iter()
        .find_map(|action| match action {
            Action::Prepare { lease, .. } => Some(lease),
            _ => None,
        })
        .unwrap();
    assert_eq!(core.live_count(), 1);
    assert!(!has_terminal(&core.tick(), 1, Outcome::Success));
    assert!(core.first_frame(&lease));
    assert!(!has_terminal(
        &core.begin_fade(&lease, true),
        1,
        Outcome::Success
    ));
    clock.0.set(300);
    assert!(!has_terminal(&core.tick(), 1, Outcome::Success));
    let actions = core.presented(&lease);
    assert!(has_terminal(&actions, 1, Outcome::Success));
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Persist { .. }))
    );
    assert_eq!(core.displayed(), Some(AttemptGeneration(1)));
    assert_eq!(core.saved_generation(), None);
}

fn volatile_request(n: u64) -> Request<u64> {
    Request {
        ticket: n,
        generation: AttemptGeneration(n),
        persistence: Persistence::Volatile,
    }
}

fn prepare_volatile(core: &mut Transition<u64, Clock>, n: u64) -> SessionLease {
    core.replace(volatile_request(n))
        .unwrap()
        .into_iter()
        .find_map(|action| match action {
            Action::Prepare { lease, .. } => Some(lease),
            _ => None,
        })
        .unwrap()
}

fn running_volatile(core: &mut Transition<u64, Clock>, clock: &Clock) -> SessionLease {
    let lease = prepare_volatile(core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(300);
    core.tick();
    assert!(has_terminal(&core.presented(&lease), 1, Outcome::Success));
    lease
}

#[test]
fn volatile_switch_waits_for_the_final_frame_and_old_content_release_without_saving() {
    let (mut core, clock) = setup();
    let old = running_volatile(&mut core, &clock);
    let new = prepare_volatile(&mut core, 2);
    assert_eq!(core.live_count(), 2);
    core.first_frame(&new);
    core.begin_fade(&new, true);
    clock.0.set(450);
    core.tick();
    assert_eq!(core.mix(old.id()).unwrap().opacity, 0.5);
    assert_eq!(core.mix(new.id()).unwrap().opacity, 0.5);
    clock.0.set(600);
    assert!(!has_terminal(&core.tick(), 2, Outcome::Success));
    let actions = core.presented(&new);
    assert!(!has_terminal(&actions, 2, Outcome::Success));
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Stop { session } if *session == old.id()))
    );
    let actions = core.released(old).unwrap();
    assert!(has_terminal(&actions, 2, Outcome::Success));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    assert_eq!(core.saved_generation(), None);
    assert_eq!(core.live_count(), 1);
}

#[test]
fn failed_or_cancelled_volatile_content_preserves_the_old_display() {
    for cancel in [false, true] {
        let (mut core, clock) = setup();
        let old = running_volatile(&mut core, &clock);
        let new = prepare_volatile(&mut core, 2);
        if cancel {
            core.cancel(AttemptGeneration(2)).unwrap();
        } else {
            core.first_frame(&new);
            core.begin_fade(&new, true);
            clock.0.set(450);
            core.tick();
            core.failed(&new);
        }
        let actions = core.released(new).unwrap();
        assert!(has_terminal(
            &actions,
            2,
            if cancel {
                Outcome::Cancelled(CancellationReason::Requested)
            } else {
                Outcome::Failed
            }
        ));
        assert_eq!(core.mix(old.id()).unwrap().opacity, 1.0);
        assert_eq!(core.displayed(), Some(AttemptGeneration(1)));
        assert_eq!(core.saved_generation(), None);
        assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    }
}

#[test]
fn volatile_stop_reclaims_both_contents_before_success_without_persisting() {
    let (mut core, clock) = setup();
    let old = running_volatile(&mut core, &clock);
    let new = prepare_volatile(&mut core, 2);
    core.first_frame(&new);
    core.begin_fade(&new, true);
    clock.0.set(450);
    core.tick();
    let actions = core.stop(volatile_request(3)).unwrap();
    assert!(!has_terminal(&actions, 3, Outcome::Success));
    assert!(!has_terminal(
        &core.released(old).unwrap(),
        3,
        Outcome::Success
    ));
    let actions = core.released(new).unwrap();
    assert!(has_terminal(&actions, 3, Outcome::Success));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    assert_eq!(core.live_count(), 0);
}

#[test]
fn cancelled_playlist_advance_keeps_the_old_display_saved() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare_playlist_advance(&mut core, 2);
    core.cancel(AttemptGeneration(2)).unwrap();
    let actions = core.released(next).unwrap();
    assert!(has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Requested)
    ));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    assert_eq!(core.mix(old.id()).unwrap().opacity, 1.0);
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert!(!core.unsaved());
}

#[test]
fn successful_playlist_advance_updates_saved_display_without_persistence() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare_playlist_advance(&mut core, 2);
    assert!(core.first_frame(&next));
    core.begin_fade(&next, true);
    clock.0.set(600);
    core.tick();
    let actions = core.presented(&next);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Stop { session } if *session == old.id()))
    );
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    let actions = core.released(old).unwrap();
    assert!(has_terminal(&actions, 2, Outcome::Success));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    assert_eq!(core.displayed(), Some(AttemptGeneration(2)));
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(2)));
    assert!(!core.unsaved());
}

#[test]
fn failed_playlist_fade_restores_the_saved_old_item() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare_playlist_advance(&mut core, 2);
    assert!(core.first_frame(&next));
    core.begin_fade(&next, true);
    clock.0.set(450);
    core.tick();
    assert_eq!(core.mix(old.id()).unwrap().opacity, 0.5);
    core.failed(&next);
    let actions = core.released(next).unwrap();
    assert!(has_terminal(&actions, 2, Outcome::Failed));
    assert_eq!(core.mix(old.id()).unwrap().opacity, 1.0);
    assert_eq!(core.displayed(), Some(AttemptGeneration(1)));
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert!(!core.unsaved());
}

#[test]
fn playlist_advance_rejects_stale_snapshot_order_and_wrong_intent() {
    let (mut core, clock) = setup();
    let _old = running(&mut core, &clock, 1);
    let result = core.replace(Request {
        ticket: 1,
        generation: AttemptGeneration(1),
        persistence: Persistence::Advance(Box::new(snapshot(1, PlaybackIntent::Playing))),
    });
    assert_eq!(result.unwrap_err().0, Rejection::Stale);
    let result = core.stop(Request {
        ticket: 2,
        generation: AttemptGeneration(2),
        persistence: Persistence::Advance(Box::new(snapshot(1, PlaybackIntent::Playing))),
    });
    assert_eq!(result.unwrap_err().0, Rejection::Stale);
    core.observe_saved_intent(&snapshot(2, PlaybackIntent::Stopped));
    let result = core.replace(Request {
        ticket: 2,
        generation: AttemptGeneration(2),
        persistence: Persistence::Advance(Box::new(snapshot(1, PlaybackIntent::Playing))),
    });
    assert_eq!(result.unwrap_err().0, Rejection::Stale);
    let result = core.replace(Request {
        ticket: 2,
        generation: AttemptGeneration(2),
        persistence: Persistence::Advance(Box::new(snapshot(2, PlaybackIntent::Stopped))),
    });
    assert_eq!(result.unwrap_err().0, Rejection::Stale);
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert!(!core.unsaved());
}

#[test]
fn local_stop_supersedes_playlist_advance_and_preserves_stop_persistence() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare_playlist_advance(&mut core, 2);
    core.stop(request(3)).unwrap();
    let actions = core.released(next).unwrap();
    assert!(has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Stopped)
    ));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    let token = save_token(core.released(old).unwrap());
    assert!(has_terminal(
        &core.saved(token, SaveResult::Saved),
        3,
        Outcome::Success
    ));
    assert_eq!(core.displayed(), None);
    assert_eq!(core.saved_generation(), None);
    assert!(!core.unsaved());
    assert_eq!(core.reconnect_intent(), PlaybackIntent::Stopped);
}

#[test]
fn output_loss_cancels_playlist_advance_and_retains_playing_recovery() {
    let (mut core, clock) = setup();
    let old = running(&mut core, &clock, 1);
    let next = prepare_playlist_advance(&mut core, 2);
    core.outputs_lost();
    assert!(!core.reconnect());
    let actions = core.released(next).unwrap();
    assert!(has_terminal(
        &actions,
        2,
        Outcome::Cancelled(CancellationReason::Stopped)
    ));
    assert!(!actions.iter().any(|a| matches!(a, Action::Persist { .. })));
    core.released(old).unwrap();
    assert_eq!(core.saved_generation(), Some(AttemptGeneration(1)));
    assert!(core.reconnect());
}
#[test]
fn unrelated_config_change_does_not_undo_unsaved_local_stop() {
    let (mut core, _) = setup();
    core.observe_saved_intent(&snapshot(1, PlaybackIntent::Playing));
    let token = save_token(core.stop(request(1)).unwrap());
    core.saved(token, SaveResult::Failed);
    assert!(!core.observe_saved_intent(&snapshot(2, PlaybackIntent::Playing)));
    core.outputs_lost();
    assert!(!core.reconnect());
    assert_eq!(core.applied_intent(), PlaybackIntent::Stopped);
}
#[test]
fn late_local_save_snapshot_does_not_undo_newer_local_stop() {
    let (mut core, clock) = setup();
    core.observe_saved_intent(&snapshot(1, PlaybackIntent::Playing));
    let lease = prepare(&mut core, 1);
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    clock.0.set(300);
    core.tick();
    let token = save_token(core.presented(&lease));
    core.stop(request(2)).unwrap();
    core.observe_local_save(&token, &snapshot(2, PlaybackIntent::Playing));
    core.saved(token, SaveResult::Saved);
    let stop_save = save_token(core.released(lease).unwrap());
    core.saved(stop_save, SaveResult::Failed);
    core.outputs_lost();
    assert!(!core.reconnect());
}
#[test]
fn finishing_old_fade_preserves_newer_shared_stopped_intent() {
    let (mut core, clock) = setup();
    let actions = core
        .replace(Request {
            ticket: 1,
            generation: AttemptGeneration(1),
            persistence: follow(1, PlaybackIntent::Playing),
        })
        .unwrap();
    let lease = actions
        .into_iter()
        .find_map(|a| match a {
            Action::Prepare { lease, .. } => Some(lease),
            _ => None,
        })
        .unwrap();
    core.first_frame(&lease);
    core.begin_fade(&lease, true);
    core.observe_saved_intent(&snapshot(2, PlaybackIntent::Stopped));
    clock.0.set(300);
    core.tick();
    core.presented(&lease);
    assert_eq!(core.applied_intent(), PlaybackIntent::Playing);
    assert_eq!(core.reconnect_intent(), PlaybackIntent::Stopped);
    core.outputs_lost();
    core.released(lease).unwrap();
    assert!(!core.reconnect());
}
#[test]
fn older_shared_playing_follow_cannot_override_newer_shared_stop() {
    let (mut core, _) = setup();
    core.observe_saved_intent(&snapshot(3, PlaybackIntent::Stopped));
    let rejected = core
        .replace(Request {
            ticket: 1,
            generation: AttemptGeneration(1),
            persistence: follow(2, PlaybackIntent::Playing),
        })
        .unwrap_err();
    assert_eq!(rejected.0, Rejection::Stale);
    assert_eq!(core.next_attempt(), Ok(AttemptGeneration(1)));
    core.outputs_lost();
    assert!(!core.reconnect());
}
#[test]
fn changed_saved_assignment_can_enable_reconnect_even_when_intent_stays_playing() {
    use crate::settings::{Ownership, SavedAssignment};
    use wallpaperengine_protocol::{FilePath, Wallpaper, WallpaperSource};
    let (mut core, _) = setup();
    core.observe_saved_intent(&snapshot(1, PlaybackIntent::Playing));
    let token = save_token(core.stop(request(1)).unwrap());
    core.saved(token, SaveResult::Failed);
    let mut changed = snapshot(2, PlaybackIntent::Playing);
    changed.assignment = Some(SavedAssignment {
        wallpaper: Wallpaper {
            workshop_id: None,
            source: WallpaperSource::Path {
                path: FilePath::new("/new-wallpaper").unwrap(),
            },
            properties: vec![],
            raw_properties: vec![],
            overrides: Default::default(),
            playback: Default::default(),
            presentation: Default::default(),
            assets_override: None,
        },
        ownership: Ownership::Independent,
    });
    assert!(core.observe_saved_intent(&changed));
    core.outputs_lost();
    assert!(core.reconnect());
    assert_eq!(core.applied_intent(), PlaybackIntent::Stopped);
}
#[test]
fn delayed_local_stop_save_does_not_veto_successful_newer_resume() {
    let (mut core, clock) = setup();
    core.observe_saved_intent(&snapshot(1, PlaybackIntent::Playing));
    let old = running(&mut core, &clock, 1);
    core.stop(request(2)).unwrap();
    let stop_save = save_token(core.released(old).unwrap());
    let resumed = prepare(&mut core, 3);
    core.first_frame(&resumed);
    core.begin_fade(&resumed, true);
    core.observe_local_save(&stop_save, &snapshot(2, PlaybackIntent::Stopped));
    core.saved(stop_save, SaveResult::Saved);
    clock.0.set(600);
    core.tick();
    let resume_save = save_token(core.presented(&resumed));
    core.observe_local_save(&resume_save, &snapshot(3, PlaybackIntent::Playing));
    core.saved(resume_save, SaveResult::Saved);
    core.outputs_lost();
    core.released(resumed).unwrap();
    assert!(core.reconnect());
}

#[test]
fn new_saved_request_for_identical_playback_reenables_reconnect_after_local_stop() {
    let (mut core, _) = setup();
    let original = snapshot(1, PlaybackIntent::Playing);
    core.observe_saved_intent(&original);
    let token = save_token(core.stop(request(1)).unwrap());
    core.saved(token, SaveResult::Failed);
    let mut unrelated = original.clone();
    unrelated.generation = ConfigGeneration(2);
    assert!(!core.observe_saved_intent(&unrelated));
    core.outputs_lost();
    assert!(!core.reconnect());
    let mut same_playback = unrelated;
    same_playback.generation = ConfigGeneration(3);
    same_playback.request_generation = wallpaperengine_protocol::RequestGeneration(2);
    assert!(core.observe_saved_intent(&same_playback));
    core.outputs_lost();
    assert!(core.reconnect());
}
