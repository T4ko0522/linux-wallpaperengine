use super::*;
use std::slice::from_ref;
fn output(r: &mut Router, name: &str) -> OutputConnection {
    r.connect(OutputId::new(name).unwrap()).unwrap()
}
fn install(r: &mut Router, outputs: &[OutputConnection]) -> RoutedSession {
    let id = r.prepare(outputs).unwrap();
    r.ready(id).unwrap();
    r.begin_apply(id).unwrap();
    r.presented(id).unwrap();
    id
}
#[test]
fn partial_span_keeps_sibling_and_failed_preparation_keeps_routes() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let old = install(&mut r, &[a.clone(), b.clone()]);
    let failed = r.prepare(from_ref(&a)).unwrap();
    r.fail(failed).unwrap();
    assert_eq!(r.owner(&a), Some(old));
    assert_eq!(r.owner(&b), Some(old));
    r.released(failed).unwrap();
    let new = r.prepare(from_ref(&a)).unwrap();
    r.ready(new).unwrap();
    let plan = r.begin_apply(new).unwrap();
    assert_eq!(plan.outputs.len(), 1);
    assert_eq!(plan.outputs[0].previous, Some(old));
    assert_eq!(plan.retained[&old], BTreeSet::from([b.clone()]));
    r.presented(new).unwrap();
    assert_eq!(r.owner(&a), Some(new));
    assert_eq!(r.owner(&b), Some(old));
    assert_eq!(r.running_sessions(), BTreeSet::from([old, new]));
    assert_eq!(r.released(old), Err(RouteError::NotRetiring));
}
#[test]
fn merge_two_domains_retains_both_until_ack_and_bounds_next_prepare() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let x = install(&mut r, from_ref(&a));
    let y = install(&mut r, from_ref(&b));
    let z = r.prepare(&[a.clone(), b.clone()]).unwrap();
    r.ready(z).unwrap();
    let plan = r.begin_apply(z).unwrap();
    assert_eq!(
        plan.outputs
            .iter()
            .map(|c| c.previous.unwrap())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([x, y])
    );
    assert_eq!(r.running_sessions(), BTreeSet::from([x, y, z]));
    assert_eq!(r.live_count(), 3); // two per output, not two per merged domain
    r.presented(z).unwrap();
    assert_eq!(r.running_sessions(), BTreeSet::from([z]));
    assert_eq!(r.retiring_sessions(), BTreeSet::from([x, y]));
    assert_eq!(r.prepare(from_ref(&a)), Err(RouteError::Capacity));
    r.released(x).unwrap();
    r.released(y).unwrap();
    assert_eq!(r.live_count(), 1);
    assert!(r.prepare(&[a]).is_ok());
}
#[test]
fn hotplug_preserves_sibling_and_rejects_stale_incarnation() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let old = install(&mut r, &[a.clone(), b.clone()]);
    assert!(r.disconnect(&a).unwrap().is_empty());
    assert_eq!(r.owner(&b), Some(old));
    assert!(r.retiring_sessions().is_empty());
    r.disconnect(&b).unwrap();
    assert_eq!(r.retiring_sessions(), BTreeSet::from([old]));
    let fresh = output(&mut r, "B");
    assert_ne!(b, fresh);
    assert_eq!(r.prepare(from_ref(&b)), Err(RouteError::StaleConnection));
    assert_eq!(r.disconnect(&b), Err(RouteError::StaleConnection));
    assert_eq!(r.prepare(from_ref(&fresh)), Err(RouteError::Capacity));
    r.released(old).unwrap();
    let new = install(&mut r, from_ref(&fresh));
    assert_ne!(old, new);
    assert_eq!(r.owner(&fresh), Some(new));
    assert_eq!(r.running_sessions(), BTreeSet::from([new]));
    assert_eq!(r.live_count(), 1);
}
#[test]
fn disconnected_fade_rolls_back_connected_siblings_and_late_present_is_rejected() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let old = install(&mut r, &[a.clone(), b.clone()]);
    let new = r.prepare(&[a.clone(), b.clone()]).unwrap();
    r.ready(new).unwrap();
    r.begin_apply(new).unwrap();
    assert_eq!(r.disconnect(&a).unwrap(), vec![new]);
    assert_eq!(r.presented(new), Err(RouteError::WrongPhase));
    assert_eq!(r.owner(&b), Some(old));
    assert_eq!(r.running_sessions(), BTreeSet::from([old]));
    r.released(new).unwrap();
}
#[test]
fn independent_operations_and_failed_fade_do_not_mutate_other_owners() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let old = install(&mut r, &[a.clone(), b.clone()]);
    let x = r.prepare(from_ref(&a)).unwrap();
    let y = r.prepare(from_ref(&b)).unwrap();
    r.ready(x).unwrap();
    r.ready(y).unwrap();
    r.begin_apply(x).unwrap();
    r.begin_apply(y).unwrap();
    r.presented(x).unwrap();
    r.fail(y).unwrap();
    assert_eq!(r.owner(&a), Some(x));
    assert_eq!(r.owner(&b), Some(old));
    assert_eq!(r.running_sessions(), BTreeSet::from([old, x]));
    assert_eq!(r.retiring_sessions(), BTreeSet::from([y]));
}
#[test]
fn admission_and_ack_reject_invalid_or_foreign_identifiers() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    assert_eq!(r.prepare(&[]), Err(RouteError::InvalidOutputs));
    assert_eq!(
        r.prepare(&[a.clone(), a.clone()]),
        Err(RouteError::InvalidOutputs)
    );
    let x = r.prepare(from_ref(&a)).unwrap();
    assert_eq!(r.prepare(from_ref(&a)), Err(RouteError::Busy));
    assert_eq!(r.begin_apply(x), Err(RouteError::WrongPhase));
    assert_eq!(r.released(x), Err(RouteError::NotRetiring));
    let mut other = Router::default();
    assert_eq!(other.ready(x), Err(RouteError::UnknownSession));
    assert_eq!(other.released(x), Err(RouteError::NotRetiring));
    assert_eq!(other.prepare(&[a]), Err(RouteError::StaleConnection));
    r.fail(x).unwrap();
    r.released(x).unwrap();
    assert_eq!(r.released(x), Err(RouteError::NotRetiring));
}
#[test]
fn partial_stop_preserves_sibling_and_cancels_incoming_span() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let old = install(&mut r, &[a.clone(), b.clone()]);
    let next = r.prepare(&[a.clone(), b.clone()]).unwrap();
    r.ready(next).unwrap();
    r.begin_apply(next).unwrap();
    assert_eq!(r.stop(from_ref(&a)).unwrap(), vec![next]);
    assert_eq!(r.owner(&a), None);
    assert_eq!(r.owner(&b), Some(old));
    assert_eq!(r.retiring_sessions(), BTreeSet::from([next]));
    r.released(next).unwrap();
    assert!(r.stop(from_ref(&a)).unwrap().is_empty());
    r.stop(&[b]).unwrap();
    assert_eq!(r.retiring_sessions(), BTreeSet::from([old]));
    r.released(old).unwrap();
    assert!(r.prepare(&[a]).is_ok());
}
#[test]
fn frame_routes_refresh_after_parallel_partial_fade_finishes() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let old = install(&mut r, &[a.clone(), b.clone()]);
    let x = r.prepare(from_ref(&a)).unwrap();
    let y = r.prepare(from_ref(&b)).unwrap();
    r.ready(x).unwrap();
    r.ready(y).unwrap();
    r.begin_apply(x).unwrap();
    r.begin_apply(y).unwrap();
    assert_eq!(r.applying_plans().len(), 2);
    r.presented(x).unwrap();
    let plans = r.applying_plans();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].incoming, y);
    assert!(plans[0].retained[&old].is_empty());
    assert_eq!(plans[0].outputs[0].previous, Some(old));
}
#[test]
fn preparation_teardown_blocks_reuse_until_real_ack() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let incoming = r.prepare(from_ref(&a)).unwrap();
    assert_eq!(r.disconnect(&a).unwrap(), vec![incoming]);
    let fresh = output(&mut r, "A");
    assert_eq!(r.ready(incoming), Err(RouteError::WrongPhase));
    assert_eq!(r.prepare(from_ref(&fresh)), Err(RouteError::Capacity));
    r.released(incoming).unwrap();
    assert!(r.prepare(&[fresh]).is_ok());
}
#[test]
fn stale_multi_output_stop_is_atomic() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let old = install(&mut r, from_ref(&a));
    r.disconnect(&b).unwrap();
    assert_eq!(r.stop(&[a.clone(), b]), Err(RouteError::StaleConnection));
    assert_eq!(r.owner(&a), Some(old));
}
#[test]
fn repeated_stop_can_wait_for_its_existing_retirement_without_other_domains() {
    let mut r = Router::default();
    let a = output(&mut r, "A");
    let b = output(&mut r, "B");
    let x = install(&mut r, from_ref(&a));
    let y = install(&mut r, from_ref(&b));
    r.stop(from_ref(&a)).unwrap();
    r.stop(from_ref(&b)).unwrap();
    assert!(r.stop(from_ref(&a)).unwrap().is_empty());
    assert_eq!(r.retiring_for(from_ref(&a)), BTreeSet::from([x]));
    assert_eq!(r.retiring_for(&[b]), BTreeSet::from([y]));
    r.released(x).unwrap();
    assert!(r.retiring_for(&[a]).is_empty());
    assert_eq!(r.live_count(), 1);
}
