use pinc::{Error as Pinc, ErrorKind};

use super::*;

/// Which side of the dial each kind of failure is, for both checks: a refusal
/// the node made, a table that is full, an endpoint that stopped, a bad
/// configuration and a connection this node closed never left it and are its
/// own; the peer's refusal or close, a handshake that timed out or found no
/// route, and the errors of a stream, which a dial does not give, are the
/// peer's. Each is its own row, so that one moved to the other side fails.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn every_kind_of_dial_failure_is_told_on_the_side_that_failed() {
    let closed = |by_peer| ErrorKind::Closed { code: 1, by_peer };
    let table = [
        ("busy", ErrorKind::Busy, true),
        ("shutdown", ErrorKind::Shutdown, true),
        ("config", ErrorKind::Config, true),
        ("refused", ErrorKind::Refused, true),
        ("closed by this node", closed(false), true),
        ("closed by the peer", closed(true), false),
        (
            "denied by the peer",
            ErrorKind::Closed {
                code: pinc::DENIED,
                by_peer: true,
            },
            false,
        ),
        ("timed out", ErrorKind::TimedOut, false),
        ("unreachable", ErrorKind::Unreachable, false),
        ("reset", ErrorKind::Reset(3), false),
        ("stopped", ErrorKind::Stopped(3), false),
        ("too large", ErrorKind::TooLarge, false),
    ];
    for (label, kind, here) in table {
        for check in [AdmissionCheck::Answered, AdmissionCheck::Serving] {
            let told = Unconnected::of_dial(Pinc::new(kind, "a failure"), check);
            assert_eq!(
                matches!(told, Unconnected::Here(_)),
                here,
                "{label}: {told:?}"
            );
        }
    }
}
