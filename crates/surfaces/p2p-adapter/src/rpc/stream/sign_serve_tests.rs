use db::stream::signing::session_lifetime;

use super::*;

fn seen_with_a_wave_open() -> Seen {
    let seen = Seen::default();
    seen.note_wave(1, 1);
    seen
}

/// The cut for a session that ran out of time with the token good for `left`
/// more seconds, at a moment the Unix epoch says is 1000 seconds in.
fn cut_by_time(left: u64) -> Failure {
    let now = Duration::from_secs(1000);
    let expiration = 1000 + left;
    let lifetime = session_lifetime(now, expiration).expect("the token is good");
    let far = u64::MAX;
    cut(&Ended::Time, &seen_with_a_wave_open(), far, lifetime)
        .expect("a caller still there is told")
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_is_capped_when_its_limit_and_not_its_token_is_what_ends_it() {
    let at = |left: u64| cut_by_time(left).status;
    assert_eq!(at(3600), 408, "a long token is cut by the session's limit");
    assert_eq!(at(SESSION_TIMEOUT.as_secs()), 408);
    assert_eq!(
        at(SESSION_TIMEOUT.as_secs() - 1),
        403,
        "the token ends first"
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_that_reached_its_limit_says_so_with_408_and_that_nothing_was_written() {
    let failure = cut_by_time(3600);
    assert_eq!(failure.status, 408);
    assert_eq!(
        failure.message,
        "the client signing session reached its time limit of 90 seconds"
    );
    // A wave was open and unanswered, so the mutation could not commit.
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_that_met_its_tokens_end_says_the_token_expired() {
    let failure = cut_by_time(30);
    assert_eq!(
        (failure.status, failure.message.as_str()),
        (403, TOKEN_EXPIRED)
    );
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_node_that_stops_cuts_a_session_with_503_and_a_caller_that_left_is_told_nothing() {
    let seen = seen_with_a_wave_open();
    let failure = cut(&Ended::Stopping, &seen, u64::MAX, SESSION_TIMEOUT).expect("told");
    assert_eq!(
        (failure.status, failure.message.as_str()),
        (503, SHUTTING_DOWN)
    );
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
    assert!(cut(
        &Ended::Session(SessionEnd::Closed),
        &seen,
        u64::MAX,
        SESSION_TIMEOUT
    )
    .is_none());
}
