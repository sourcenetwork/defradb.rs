use super::*;

fn peer(number: usize) -> PeerId {
    PeerId::new(format!("peer {number}"))
}

fn admission() -> Admission {
    Admission::new(&RpcLimits::default())
}

/// What a session past a limit is told, as over HTTP, and that its write did
/// not happen.
fn assert_full(refused: Result<Place, Failure>) {
    let failure = refused.err().expect("the place is refused");
    assert_eq!(failure.status, 503);
    assert_eq!(failure.message, "client signing capacity reached");
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
}

fn assert_backups_full(refused: Result<Place, Failure>, outcome: Option<WriteOutcome>) {
    let failure = refused.err().expect("the place is refused");
    assert_eq!(failure.status, 503);
    assert_eq!(
        failure.message,
        "too many backups running over P2P: at most 2 per peer and 8 in all"
    );
    assert_eq!(failure.outcome, outcome);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_peer_holds_four_places_and_a_place_it_frees_serves_it_again() {
    let admission = admission();
    let mut held: Vec<_> = (0..4)
        .map(|_| admission.sign(&peer(1)).expect("a place"))
        .collect();
    assert_full(admission.sign(&peer(1)));
    let other = admission.sign(&peer(2)).expect("another peer has its own");
    held.pop();
    held.push(
        admission
            .sign(&peer(1))
            .expect("a freed place serves again"),
    );
    assert_full(admission.sign(&peer(1)));
    drop((held, other));
    assert!(admission.sign(&peer(1)).is_ok());
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn all_peers_together_run_thirty_two_signing_sessions_and_a_freed_place_serves_again() {
    let admission = admission();
    let mut held = Vec::new();
    for number in 0..8 {
        for _ in 0..4 {
            held.push(admission.sign(&peer(number)).expect("a place"));
        }
    }
    assert_full(admission.sign(&peer(32)));
    held.pop();
    let served = admission.sign(&peer(32));
    assert!(
        served.is_ok(),
        "a freed place serves a peer that was refused"
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_refused_for_want_of_a_place_is_counted_as_a_refused_stream() {
    let admission = admission();
    let held: Vec<_> = (0..4)
        .map(|_| admission.sign(&peer(1)).expect("a place"))
        .collect();
    let before = telemetry::p2p_rpc_streams_refused_count();
    assert_full(admission.sign(&peer(1)));
    assert_full(admission.sign(&peer(1)));
    assert!(telemetry::p2p_rpc_streams_refused_count() >= before + 2);
    drop(held);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.places")]
fn a_peer_holds_two_backups_and_a_backup_it_ends_serves_it_again() {
    let admission = admission();
    let mut held: Vec<_> = (0..2)
        .map(|_| admission.backup(&peer(1), true).expect("a place"))
        .collect();
    assert_backups_full(
        admission.backup(&peer(1), true),
        Some(WriteOutcome::Aborted),
    );
    let other = admission
        .backup(&peer(2), true)
        .expect("another peer has its own");
    held.pop();
    held.push(
        admission
            .backup(&peer(1), true)
            .expect("a freed place serves again"),
    );
    assert_backups_full(
        admission.backup(&peer(1), true),
        Some(WriteOutcome::Aborted),
    );
    drop((held, other));
    assert!(admission.backup(&peer(1), true).is_ok());
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.places")]
fn all_peers_together_run_eight_backups_and_a_freed_place_serves_again() {
    let admission = admission();
    let mut held = Vec::new();
    for number in 0..4 {
        for _ in 0..2 {
            held.push(admission.backup(&peer(number), false).expect("a place"));
        }
    }
    assert_backups_full(admission.backup(&peer(9), false), None);
    held.pop();
    assert!(
        admission.backup(&peer(9), false).is_ok(),
        "a freed place serves a peer that was refused"
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.places")]
fn a_backup_refused_for_want_of_a_place_is_counted_as_a_refused_stream() {
    let admission = admission();
    let held: Vec<_> = (0..2)
        .map(|_| admission.backup(&peer(1), false).expect("a place"))
        .collect();
    let before = telemetry::p2p_rpc_streams_refused_count();
    assert_backups_full(admission.backup(&peer(1), false), None);
    assert!(telemetry::p2p_rpc_streams_refused_count() > before);
    drop(held);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
fn the_places_an_operator_sets_are_the_places_peers_meet() {
    let admission = Admission::new(&RpcLimits {
        signing_per_peer: 1,
        backups_per_peer: 5,
        ..RpcLimits::default()
    });
    let _one = admission.sign(&peer(1)).unwrap();
    assert_full(admission.sign(&peer(1)));
    let held: Vec<_> = (0..5)
        .map(|_| admission.backup(&peer(1), false).unwrap())
        .collect();
    let failure = admission.backup(&peer(1), false).err().unwrap();
    assert_eq!(
        failure.message,
        "too many backups running over P2P: at most 5 per peer and 8 in all"
    );
    drop(held);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.list")]
fn a_list_past_the_limit_is_refused_by_name_and_a_write_is_told_it_did_not_happen() {
    let admission = Admission::new(&RpcLimits {
        max_list_items: 3,
        ..RpcLimits::default()
    });
    let before = telemetry::p2p_rpc_lists_refused_count();
    assert!(admission.list(3, true).is_ok());
    let read = admission.list(4, false).unwrap_err();
    assert_eq!(read.status, 400);
    assert_eq!(
        read.message,
        "a list of 4 items is past the limit of 3 items a call may list \
         (net.p2p_rpc_max_list_items)"
    );
    assert_eq!(read.outcome, None);
    let write = admission.list(4, true).unwrap_err();
    assert_eq!(write.outcome, Some(WriteOutcome::Aborted));
    assert!(telemetry::p2p_rpc_lists_refused_count() >= before + 2);
}
