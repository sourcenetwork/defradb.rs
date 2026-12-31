use std::net::SocketAddr;

use super::*;

fn source() -> pinc::Error {
    pinc::Error::new(pinc::ErrorKind::Unreachable, "a failure")
}

/// What every error of this crate says of how far a request got. The table
/// names each variant, so a new one is missed here only after `reach` itself
/// refused to compile without it; only the errors that come before the peer
/// could run anything rule that out.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn only_the_errors_before_anything_could_run_say_so() {
    let socket: SocketAddr = ([127, 0, 0, 1], 1).into();
    let io = || std::io::Error::other("an io failure");
    let table: Vec<(Error, Reach)> = vec![
        // Before the peer could run anything.
        (
            Error::NotConnected(p2p::Error::Transport("dial: no address".into())),
            Reach::NoConnection,
        ),
        (
            Error::NotSent(p2p::Error::Transport("dial: the table is full".into())),
            Reach::NothingSent,
        ),
        (Error::EndpointBusy, Reach::NothingSent),
        (Error::P2p(p2p::Error::ChannelSend), Reach::NothingSent),
        (
            Error::P2p(p2p::Error::RequestTooLarge {
                tag: "t".into(),
                len: 2,
                max: 1,
            }),
            Reach::NothingSent,
        ),
        (Error::InvalidPeerId(source()), Reach::NothingSent),
        (Error::EmptyAddress, Reach::NothingSent),
        (
            Error::InvalidAddress {
                address: "a".into(),
                source: source(),
            },
            Reach::NothingSent,
        ),
        // The peer's reset says its own code.
        (
            Error::StreamReset {
                code: 3,
                source: source(),
            },
            Reach::Reset(3),
        ),
        (Error::P2p(p2p::Error::StreamReset(9)), Reach::Reset(9)),
        // Everything else may have run.
        (
            Error::P2p(p2p::Error::Transport("a failure".into())),
            Reach::Unknown,
        ),
        (Error::P2p(p2p::Error::ChannelReceive), Reach::Unknown),
        (
            Error::P2p(p2p::Error::ConnectionTimeout("p".into())),
            Reach::Unknown,
        ),
        (
            Error::AllowlistEntry {
                entry: "e",
                id: "i".into(),
                source: source(),
            },
            Reach::Unknown,
        ),
        (Error::TooManyHubs { max: 1, count: 2 }, Reach::Unknown),
        (Error::MaxConnections { max: 1, count: 2 }, Reach::Unknown),
        (Error::MaxTopics { max: 1, count: 2 }, Reach::Unknown),
        (
            Error::HubAddressCount {
                ticket: "t".into(),
                count: 2,
            },
            Reach::Unknown,
        ),
        (Error::UnknownHubScheme("h".into()), Reach::Unknown),
        (Error::HubAddress("h".into()), Reach::Unknown),
        (Error::Tls("t".into()), Reach::Unknown),
        (Error::HubCa("c".into()), Reach::Unknown),
        (Error::Random("r".into()), Reach::Unknown),
        (
            Error::Bind {
                socket: "udp",
                address: socket,
                source: io(),
            },
            Reach::Unknown,
        ),
        (Error::LocalAddress(io()), Reach::Unknown),
        (
            Error::Protocol {
                context: "c",
                detail: "",
                source: source(),
            },
            Reach::Unknown,
        ),
        (
            Error::Refused {
                context: "c",
                source: source(),
            },
            Reach::Unknown,
        ),
        (
            Error::ReservedStreamCode { code: 1, min: 2 },
            Reach::Unknown,
        ),
        (
            Error::StreamCodeTooLarge { code: 2, max: 1 },
            Reach::Unknown,
        ),
        (Error::ConnectionClosed { source: None }, Reach::Unknown),
        (
            Error::UnexpectedEof {
                expected: 2,
                received: 1,
            },
            Reach::Unknown,
        ),
        (Error::Stream(source()), Reach::Unknown),
        (
            Error::GenerateSeed(crypto::Error::EmptyVerificationBatch),
            Reach::Unknown,
        ),
        (
            Error::PeerIdentity {
                context: "c",
                source: identity::Error::UnknownKeyType("k".into()),
            },
            Reach::Unknown,
        ),
        (
            Error::SeedIo {
                operation: "read",
                path: "p".into(),
                source: io(),
            },
            Reach::Unknown,
        ),
    ];
    for (error, reach) in table {
        assert_eq!(error.reach(), reach, "{error}");
    }
}
