use rustmine::status::{BackendStatus, ChangeReason, LifecycleEvent, backend_changes};

fn backend(name: &str, reachable: bool) -> BackendStatus {
    BackendStatus {
        name: name.into(),
        provider: "static".into(),
        address: "127.0.0.1:7551".into(),
        network_id: Some("42".into()),
        reachable,
        // A world that has answered at least once.
        last_seen_ms: Some(0),
        advertisement: None,
    }
}

fn never_seen(name: &str) -> BackendStatus {
    BackendStatus {
        last_seen_ms: None,
        ..backend(name, false)
    }
}

#[test]
fn a_first_snapshot_discovers_every_world() {
    let changes = backend_changes(&[], &[backend("a", true), backend("b", false)]);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].backend, "a");
    assert_eq!(changes[0].event, LifecycleEvent::Added);
    assert_eq!(changes[0].reason, ChangeReason::Discovered);
    assert_eq!(changes[1].backend, "b");
    assert_eq!(changes[1].reason, ChangeReason::Discovered);
}

#[test]
fn an_unchanged_snapshot_produces_nothing() {
    let snapshot = [backend("a", true), backend("b", false)];
    assert!(backend_changes(&snapshot, &snapshot).is_empty());
}

#[test]
fn a_world_going_quiet_is_removed_as_unreachable() {
    let changes = backend_changes(&[backend("a", true)], &[backend("a", false)]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].event, LifecycleEvent::Removed);
    assert_eq!(changes[0].reason, ChangeReason::Unreachable);
}

#[test]
fn a_world_answering_again_is_added_as_reachable() {
    let changes = backend_changes(&[backend("a", false)], &[backend("a", true)]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].event, LifecycleEvent::Added);
    assert_eq!(changes[0].reason, ChangeReason::Reachable);
}

#[test]
fn the_first_answer_of_a_configured_world_is_not_a_return() {
    let changes = backend_changes(&[never_seen("a")], &[backend("a", true)]);
    assert!(changes.is_empty(), "{changes:?}");
}

#[test]
fn metadata_churn_alone_is_not_an_event() {
    let mut later = backend("a", true);
    later.last_seen_ms = Some(60_000);
    later.advertisement = Some(serde_json::json!({"layout": 7, "name": "World A"}));
    assert!(backend_changes(&[backend("a", true)], &[later]).is_empty());
}

#[test]
fn a_removed_line_carries_the_previous_address() {
    let mut before = backend("a", true);
    before.address = "10.0.0.1:7551".into();
    let mut after = backend("a", false);
    after.address = "10.0.0.2:7551".into();
    let changes = backend_changes(&[before], &[after]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].reason, ChangeReason::Unreachable);
    assert_eq!(changes[0].address, "10.0.0.1:7551");
}

#[test]
fn a_world_leaving_its_provider_is_gone() {
    let changes = backend_changes(
        &[backend("a", true), backend("b", true)],
        &[backend("b", true)],
    );
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].backend, "a");
    assert_eq!(changes[0].event, LifecycleEvent::Removed);
    assert_eq!(changes[0].reason, ChangeReason::Gone);
}

#[test]
fn an_unreachable_world_leaving_is_gone_not_unreachable() {
    let changes = backend_changes(&[backend("a", false)], &[]);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].reason, ChangeReason::Gone);
}

#[test]
fn the_same_name_under_two_providers_stays_distinct() {
    let mut docker = backend("world", true);
    docker.provider = "docker".into();
    let changes = backend_changes(&[], &[docker, backend("world", true)]);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].provider, "docker");
    assert_eq!(changes[1].provider, "static");
}

#[test]
fn odd_names_do_not_confuse_the_diff() {
    let odd = backend("wörld \"one\"\\two", true);
    let changes = backend_changes(&[], std::slice::from_ref(&odd));
    assert_eq!(changes[0].backend, "wörld \"one\"\\two");
    assert!(backend_changes(std::slice::from_ref(&odd), std::slice::from_ref(&odd)).is_empty());
}

#[test]
fn keying_uses_provider_as_well_as_name() {
    let mut docker = backend("world", true);
    docker.provider = "docker".into();
    let changes = backend_changes(&[docker], &[backend("world", true)]);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].provider, "docker");
    assert_eq!(changes[0].event, LifecycleEvent::Removed);
    assert_eq!(changes[0].reason, ChangeReason::Gone);
    assert_eq!(changes[1].provider, "static");
    assert_eq!(changes[1].event, LifecycleEvent::Added);
    assert_eq!(changes[1].reason, ChangeReason::Discovered);
}

#[test]
fn changes_are_sorted_by_name_then_provider() {
    let mut docker = backend("world", true);
    docker.provider = "docker".into();
    let changes = backend_changes(
        &[],
        &[
            backend("b", true),
            backend("a", true),
            backend("world", true),
            docker,
        ],
    );
    assert_eq!(changes[0].backend, "a");
    assert_eq!(changes[1].backend, "b");
    // A same-name pair passed static-then-docker comes back docker first.
    assert_eq!(changes[2].backend, "world");
    assert_eq!(changes[2].provider, "docker");
    assert_eq!(changes[3].backend, "world");
    assert_eq!(changes[3].provider, "static");
}

#[test]
fn the_vocabulary_strings_are_exact() {
    assert_eq!(LifecycleEvent::Added.as_str(), "added");
    assert_eq!(LifecycleEvent::Removed.as_str(), "removed");
    assert_eq!(ChangeReason::Discovered.as_str(), "discovered");
    assert_eq!(ChangeReason::Reachable.as_str(), "reachable");
    assert_eq!(ChangeReason::Unreachable.as_str(), "unreachable");
    assert_eq!(ChangeReason::Gone.as_str(), "gone");
}
