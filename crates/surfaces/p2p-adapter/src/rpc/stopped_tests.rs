//! What a stream that stopped comes to, for every error it can stop with.

use defra_pinc::{
    Error, RESET_BUSY, RESET_MESSAGE_TOO_LARGE, RESET_STALLED, RESET_UNKNOWN_SERVICE,
};
use query::txn::WriteOutcome;

use super::tests::endpoint;
use super::*;

/// What a stopped stream is told as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Told {
    Unreachable,
    NotServed,
    Busy,
    /// An answer lost, with nothing run: `aborted` for a write.
    RanNothing,
    /// An answer lost, with the outcome the surface gives such a stream.
    Lost,
}

fn source() -> pinc::Error {
    pinc::Error::new(pinc::ErrorKind::Unreachable, "a failure")
}

pub(super) fn reset(code: u64) -> Error {
    Error::StreamReset {
        code,
        source: pinc::Error::new(pinc::ErrorKind::Reset(code), "reset"),
    }
}

pub(super) fn told(error: &CallError, may_write: bool) -> Told {
    let ran_nothing = may_write.then_some(WriteOutcome::Aborted);
    let lost = may_write.then_some(WriteOutcome::Indeterminate);
    match error {
        CallError::Unreachable { outcome, .. } if *outcome == ran_nothing => Told::Unreachable,
        CallError::NotServed { outcome, .. } if *outcome == ran_nothing => Told::NotServed,
        CallError::Busy { .. } => Told::Busy,
        CallError::NoAnswer { outcome, .. } if *outcome == ran_nothing => Told::RanNothing,
        CallError::NoAnswer { outcome, .. } if *outcome == lost => Told::Lost,
        other => panic!("{other:?}"),
    }
}

/// Every error of the transport, and every reset code, with what a stream
/// stopped by it is told as before and after a frame of the peer.
fn table() -> Vec<(String, Error, Told, Told)> {
    use Told::{Busy, Lost, NotServed, RanNothing, Unreachable};
    let mut table: Vec<(String, Error, Told, Told)> = vec![
        (
            "not connected".into(),
            Error::NotConnected(p2p::Error::Transport("dial: no address".into())),
            Unreachable,
            Lost,
        ),
        (
            "refused here".into(),
            Error::NotSent(p2p::Error::Transport("dial: the table is full".into())),
            RanNothing,
            Lost,
        ),
        ("busy".into(), Error::EndpointBusy, RanNothing, Lost),
        (
            "stopped".into(),
            Error::P2p(p2p::Error::ChannelSend),
            RanNothing,
            Lost,
        ),
        (
            "too large".into(),
            Error::P2p(p2p::Error::RequestTooLarge {
                tag: "t".into(),
                len: 2,
                max: 1,
            }),
            RanNothing,
            Lost,
        ),
        (
            "channel".into(),
            Error::P2p(p2p::Error::ChannelReceive),
            Lost,
            Lost,
        ),
        (
            "transport".into(),
            Error::P2p(p2p::Error::Transport("a failure".into())),
            Lost,
            Lost,
        ),
        (
            "protocol".into(),
            Error::Protocol {
                context: "c",
                detail: "",
                source: source(),
            },
            Lost,
            Lost,
        ),
        (
            "refused".into(),
            Error::Refused {
                context: "c",
                source: source(),
            },
            Lost,
            Lost,
        ),
        (
            "closed".into(),
            Error::ConnectionClosed { source: None },
            Lost,
            Lost,
        ),
        (
            "closed by the peer".into(),
            Error::ConnectionClosed {
                source: Some(pinc::Error::new(
                    pinc::ErrorKind::Closed {
                        code: pinc::DENIED,
                        by_peer: true,
                    },
                    "denied",
                )),
            },
            Lost,
            Lost,
        ),
        (
            "eof".into(),
            Error::UnexpectedEof {
                expected: 2,
                received: 1,
            },
            Lost,
            Lost,
        ),
        ("stream".into(), Error::Stream(source()), Lost, Lost),
    ];
    for code in (0..64).chain([u64::MAX]) {
        let (before, after) = match code {
            RESET_BUSY => (Busy, Lost),
            RESET_UNKNOWN_SERVICE => (NotServed, Lost),
            RESET_MESSAGE_TOO_LARGE | RESET_STALLED => (RanNothing, Lost),
            _ => (Lost, Lost),
        };
        table.push((format!("reset {code}"), reset(code), before, after));
    }
    table
}

/// Only an error that says nothing was run says `aborted`, and only before a
/// frame of the peer. The table lists every error of the transport and every
/// reset code, so that one that is none of them is a lost answer, whatever it
/// is; `reach` has no wildcard over the errors, so a new one is listed here
/// only when its author has said what it means.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn only_an_error_that_ran_nothing_is_aborted_and_only_before_a_frame_of_the_peer() {
    edge::testing::edge()
        .block_on(async {
            let seeds = defra_pinc::PeerSeeds::generate().unwrap();
            let peer = defra_pinc::peer_id_from_seeds(&seeds).unwrap();
            let client = RpcClient::new(endpoint(Vec::new()).await, peer, Vec::new(), None);
            for may_write in [true, false] {
                let lost = may_write.then_some(WriteOutcome::Indeterminate);
                for started in [false, true] {
                    for (label, error, before, after) in table() {
                        let expected = if started { after } else { before };
                        let error = client.stopped(error.into(), may_write, lost, started);
                        // A read has no outcome to say it ran nothing.
                        let same = |told: Told| match (may_write, told) {
                            (false, Told::RanNothing) => Told::Lost,
                            (_, told) => told,
                        };
                        assert_eq!(
                            same(told(&error, may_write)),
                            same(expected),
                            "{label}, started {started}, write {may_write}: {error:?}"
                        );
                    }
                }
            }
        })
        .unwrap();
}

/// The end of a request half that met a reset says what a read of the stream
/// would: a peer with no place, or one that serves nothing, and no other.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_request_half_stopped_by_a_refusal_says_busy_or_not_served_and_nothing_else() {
    edge::testing::edge()
        .block_on(async {
            let seeds = defra_pinc::PeerSeeds::generate().unwrap();
            let peer = defra_pinc::peer_id_from_seeds(&seeds).unwrap();
            let client = RpcClient::new(endpoint(Vec::new()).await, peer, Vec::new(), None);
            for (code, expected) in [
                (RESET_BUSY, Some(Told::Busy)),
                (RESET_UNKNOWN_SERVICE, Some(Told::NotServed)),
                (RESET_STALLED, None),
                (defra_pinc::RESET_CANCELLED, None),
            ] {
                let refusal = client.refused_by(&reset(code), true);
                assert_eq!(refusal.map(|error| told(&error, true)), expected, "{code}");
            }
            let closed = Error::ConnectionClosed { source: None };
            assert!(client.refused_by(&closed, true).is_none());
        })
        .unwrap();
}

/// What a surface tells of a connection that closed as its stream opened, which
/// only the surface knows: a call may have been carried by the connection, a
/// backup's call or a signing session's alone commits nothing.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_connection_closed_at_open_is_told_as_each_surface_may_have_carried_it() {
    edge::testing::edge()
        .block_on(async {
            let seeds = defra_pinc::PeerSeeds::generate().unwrap();
            let peer = defra_pinc::peer_id_from_seeds(&seeds).unwrap();
            let client = RpcClient::new(endpoint(Vec::new()).await, peer, Vec::new(), None);
            let closed = || Error::ConnectionClosed { source: None };
            let outcome = |error: CallError| match error {
                CallError::NoAnswer { outcome, .. } => outcome,
                other => panic!("{other:?}"),
            };
            let undecided = Some(WriteOutcome::Indeterminate);
            let ran_nothing = Some(WriteOutcome::Aborted);
            assert_eq!(outcome(client.call_not_opened(closed(), true)), undecided);
            assert_eq!(outcome(client.call_not_opened(closed(), false)), None);
            assert_eq!(
                outcome(client.backup_not_opened(closed(), true)),
                ran_nothing
            );
            assert_eq!(outcome(client.backup_not_opened(closed(), false)), None);
            assert_eq!(outcome(client.signing_not_opened(closed())), ran_nothing);
        })
        .unwrap();
}
