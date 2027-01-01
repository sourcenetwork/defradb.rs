//! An embedder's own stream protocols over pinc (`defra.stream_protocols`).
//! They are a Rust embedder API with no HTTP, CLI or Go surface, so these run
//! under the in-process client; every other client stops at `NewStreamNode`
//! with `unsupported op`.

use integration_test::actions::stream::{Handler, ProtocolSpec, ReadMode, Size, StreamNodeSpec};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AllowStreamPeer, Close, DenyStreamPeer, NewStreamNode,
    OpenStream, ReadKeptStream, UnblockStreamHandlers, Wait,
};
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn protocol(tag: &str, handler: Handler) -> ProtocolSpec {
    ProtocolSpec {
        tag: tag.into(),
        handler,
        ..Default::default()
    }
}

fn echo() -> ProtocolSpec {
    protocol("/test/echo/1", Handler::Echo)
}

fn blocking() -> ProtocolSpec {
    protocol("/test/blocking/1", Handler::Blocking)
}

fn serving(node: &str, protocols: Vec<ProtocolSpec>) -> Actions {
    NewStreamNode {
        stream: StreamNodeSpec {
            protocols,
            ..Default::default()
        },
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn refused(stream: StreamNodeSpec, error: &str) -> Actions {
    NewStreamNode {
        stream,
        expected_error: Some(error.into()),
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

fn open(from: &str, to: &str, protocol: ProtocolSpec) -> OpenStream {
    OpenStream {
        target: to.into(),
        protocol,
        request: "ping".into(),
        common: on(from),
        ..Default::default()
    }
}

fn pinged() -> Value {
    json!({ "reply": { "peer": "opener", "request": "ping" } })
}

fn ping(from: &str, to: &str) -> Actions {
    OpenStream {
        expected_data: pinged(),
        ..open(from, to, echo())
    }
    .into()
}

fn fails(open: OpenStream, error: &str) -> Actions {
    OpenStream {
        expected_error: Some(error.into()),
        ..open
    }
    .into()
}

/// Opens a stream to a `Stuck` or `Hold` handler and keeps it as `name`.
fn kept(from: &str, to: &str, protocol: ProtocolSpec, name: &str) -> Actions {
    OpenStream {
        read: ReadMode::Started,
        keep: Some(name.into()),
        expected_data: json!({ "reply": "started" }),
        ..open(from, to, protocol)
    }
    .into()
}

fn cut(from: &str, name: &str) -> Actions {
    ReadKeptStream {
        stream: name.into(),
        expected_error: Some("stream ended".into()),
        common: on(from),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.application_code")]
fn a_handler_ends_a_stream_with_an_application_code() {
    let reject = protocol("/test/reject/1", Handler::Reject);
    TestCase::from_actions(vec![
        serving("db0", vec![reject.clone()]),
        serving("db1", Vec::new()),
        fails(
            OpenStream {
                read: ReadMode::All,
                ..open("db1", "db0", reject)
            },
            &format!(
                "stream reset by the peer with code {}",
                defra_pinc::APP_CODE_MIN + 1
            ),
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.registration")]
fn a_node_refuses_a_protocol_it_cannot_serve() {
    let with = |protocols: Vec<ProtocolSpec>| StreamNodeSpec {
        protocols,
        ..Default::default()
    };
    TestCase::from_actions(vec![
        refused(
            with(vec![protocol("/defra-pinc/echo/1", Handler::Echo)]),
            "reserved",
        ),
        refused(
            with(vec![protocol("", Handler::Echo)]),
            "a tag is 1 to 64 bytes",
        ),
        refused(
            with(vec![protocol(&"a".repeat(65), Handler::Echo)]),
            "a tag is 1 to 64 bytes",
        ),
        refused(with(vec![echo(), echo()]), "registered twice"),
        refused(
            with(vec![ProtocolSpec {
                max_message: Size::AboveShare,
                ..echo()
            }]),
            "one peer may hold at most",
        ),
        refused(
            with(vec![ProtocolSpec {
                deadline_millis: Some(0),
                ..echo()
            }]),
            "a deadline is more than zero",
        ),
        refused(
            with(vec![ProtocolSpec {
                deadline_millis: Some(24 * 60 * 60 * 1000 + 1),
                ..echo()
            }]),
            "a deadline is more than zero",
        ),
        refused(
            StreamNodeSpec {
                without_network: true,
                ..with(vec![echo()])
            },
            "stream protocols require a P2P transport",
        ),
        serving(
            "db0",
            vec![ProtocolSpec {
                max_message: Size::Share,
                deadline_millis: Some(24 * 60 * 60 * 1000),
                ..protocol(&"a".repeat(64), Handler::Echo)
            }],
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.registration")]
fn opening_a_protocol_the_opener_cannot_send_fails_before_the_network() {
    TestCase::from_actions(vec![
        serving("db0", vec![echo()]),
        serving("db1", Vec::new()),
        fails(
            open(
                "db1",
                "db0",
                protocol("/defra-pinc/identity/0.1", Handler::Echo),
            ),
            "reserved",
        ),
        fails(
            OpenStream {
                request_size: Some(Size::AboveShare),
                ..open("db1", "db0", echo())
            },
            "larger than stream protocol",
        ),
        fails(
            open("db", "db0", echo()),
            "P2P is not enabled for this node",
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.round_trip")]
fn a_request_and_its_reply_round_trip_without_connecting_first() {
    TestCase::from_actions(vec![
        serving("db0", vec![echo()]),
        serving("db1", Vec::new()),
        ping("db1", "db0"),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.read_exact")]
fn read_exact_fills_across_chunks_and_rejects_a_short_stream() {
    let chunks = protocol("/test/chunks/1", Handler::Chunks);
    let short = protocol("/test/short/1", Handler::Short);
    TestCase::from_actions(vec![
        serving("db0", vec![chunks.clone(), short.clone()]),
        serving("db1", Vec::new()),
        OpenStream {
            read: ReadMode::Exact(64 * 1024 + 1),
            expected_data: json!({
                "reply": {
                    "length": 64 * 1024 + 1,
                    "first": b'a',
                    "last": b'a',
                }
            }),
            ..open("db1", "db0", chunks)
        }
        .into(),
        OpenStream {
            read: ReadMode::Exact(8),
            expected_error: Some("unexpected end of stream after 4 of 8 bytes".into()),
            ..open("db1", "db0", short)
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.round_trip")]
fn a_handler_answers_from_its_nodes_database() {
    let query = protocol("/test/query/1", Handler::Query);
    TestCase::from_actions(vec![
        serving("db0", vec![query.clone()]),
        serving("db1", Vec::new()),
        AddCollection {
            sdl: "type Book { title: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "Served over a stream" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        OpenStream {
            request: "{ Book { title } }".into(),
            expected_data: json!({ "reply": { "Book": [{ "title": "Served over a stream" }] } }),
            ..open("db1", "db0", query)
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_context")]
fn a_handler_gets_its_node_and_local_peer_id() {
    let local = protocol("/test/local/1", Handler::Local);
    TestCase::from_actions(vec![
        serving("db0", vec![local.clone()]),
        serving("db1", Vec::new()),
        AddCollection {
            sdl: "type Book { title: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "Served over a stream" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        OpenStream {
            request: "query { Book { title } }".into(),
            expected_data: json!({
                "reply": {
                    "context": "target",
                    "stream": "target",
                    "data": { "Book": [{ "title": "Served over a stream" }] },
                },
            }),
            ..open("db1", "db0", local)
        }
        .into(),
        Close {
            common: on("db0"),
            expected_data: json!({
                "contextUpgrades": false,
                "heldShutdown": true,
                "heldData": null,
                "heldError": "the node is shutting down",
            }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// The ping is served while the blocking handler still holds its thread, and
/// only then is that handler released: it reads `released`. Were handlers on
/// the endpoint's thread, the ping would wait out the handler's escape, and
/// the handler would write `never released`.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_thread")]
fn a_blocking_handler_does_not_stop_another_protocol() {
    TestCase::from_actions(vec![
        serving("db0", vec![blocking(), echo()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", blocking(), "blocking"),
        ping("db1", "db0"),
        UnblockStreamHandlers::default().into(),
        ReadKeptStream {
            stream: "blocking".into(),
            expected_data: json!({ "rest": "released" }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// db1 opens to db0 without connecting first; db0 then opens back to db1 by
/// its peer ID alone, which only the connection db1 dialled can carry.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.two_way")]
fn the_connection_a_stream_dials_serves_both_nodes() {
    TestCase::from_actions(vec![
        serving("db0", vec![echo()]),
        serving("db1", vec![echo()]),
        ping("db1", "db0"),
        OpenStream {
            by_id: true,
            expected_data: pinged(),
            ..open("db0", "db1", echo())
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.admission")]
fn a_tag_nobody_registered_is_stopped_and_the_connection_keeps_serving() {
    TestCase::from_actions(vec![
        serving("db0", vec![echo()]),
        serving("db1", Vec::new()),
        fails(
            OpenStream {
                read: ReadMode::UntilStopped,
                ..open(
                    "db1",
                    "db0",
                    protocol("/test/unregistered/1", Handler::Echo),
                )
            },
            "stream reset by the peer with code 2",
        ),
        ping("db1", "db0"),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.admission")]
fn a_peer_the_allowlist_refuses_is_served_once_allowed() {
    TestCase::from_actions(vec![
        NewStreamNode {
            stream: StreamNodeSpec {
                protocols: vec![echo()],
                explicit_allowlist: true,
                ..Default::default()
            },
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        serving("db1", Vec::new()),
        fails(open("db1", "db0", echo()), "stream failed"),
        AllowStreamPeer {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        OpenStream {
            expected_data: pinged(),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on("db1")
            },
            ..open("db1", "db0", echo())
        }
        .into(),
    ])
    .execute();
}

fn large(handler: Handler) -> ProtocolSpec {
    ProtocolSpec {
        priority: Some("control".into()),
        max_message: Size::Share,
        deadline_millis: Some(60_000),
        ..protocol("/test/large/1", handler)
    }
}

/// Two requests, each the peer's whole share, reach handlers that drop their
/// request and hang: the room went back with each request.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.budget")]
fn a_hung_handler_that_dropped_its_request_holds_no_room() {
    let stuck = large(Handler::Stuck);
    let share = |name: &str| -> Actions {
        OpenStream {
            request_size: Some(Size::Share),
            read: ReadMode::Started,
            keep: Some(name.into()),
            expected_data: json!({ "reply": "started" }),
            ..open("db1", "db0", stuck.clone())
        }
        .into()
    };
    TestCase::from_actions(vec![
        serving("db0", vec![stuck.clone()]),
        serving("db1", Vec::new()),
        share("first"),
        share("second"),
    ])
    .execute();
}

/// A handler that keeps its share-sized request holds that room, so a second
/// one is reset busy (code 4).
#[test]
#[mantra_macros::req_test("defra.stream_protocols.budget")]
fn a_handler_that_keeps_its_request_holds_its_room() {
    let hold = large(Handler::Hold);
    TestCase::from_actions(vec![
        serving("db0", vec![hold.clone()]),
        serving("db1", Vec::new()),
        OpenStream {
            request_size: Some(Size::Share),
            read: ReadMode::Started,
            keep: Some("first".into()),
            expected_data: json!({ "reply": "started" }),
            ..open("db1", "db0", hold.clone())
        }
        .into(),
        fails(
            OpenStream {
                request_size: Some(Size::Share),
                read: ReadMode::UntilStopped,
                ..open("db1", "db0", hold)
            },
            "stream reset by the peer with code 4",
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline")]
fn a_handler_past_its_deadline_is_cut_with_code_7() {
    let short = ProtocolSpec {
        deadline_millis: Some(300),
        ..protocol("/test/short/1", Handler::Stuck)
    };
    TestCase::from_actions(vec![
        serving("db0", vec![short.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", short, "s"),
        ReadKeptStream {
            stream: "s".into(),
            expected_error: Some("stream reset by the peer with code 7".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.opener")]
fn an_opener_read_from_a_silent_peer_fails_at_the_protocol_deadline() {
    let served = ProtocolSpec {
        deadline_millis: Some(60_000),
        ..protocol("/test/silent/1", Handler::Silent)
    };
    let opened = ProtocolSpec {
        deadline_millis: Some(200),
        ..served.clone()
    };
    TestCase::from_actions(vec![
        serving("db0", vec![served]),
        serving("db1", Vec::new()),
        fails(
            OpenStream {
                read: ReadMode::All,
                ..open("db1", "db0", opened)
            },
            "stream deadline exceeded",
        ),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.stream_limit")]
fn a_peer_cannot_open_more_streams_than_the_protocol_allows() {
    let limited = ProtocolSpec {
        max_streams_per_peer: Some(2),
        deadline_millis: Some(60_000),
        ..protocol("/test/limited/1", Handler::Stuck)
    };
    TestCase::from_actions(vec![
        serving("db0", vec![limited.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", limited.clone(), "first"),
        kept("db1", "db0", limited.clone(), "second"),
        fails(
            OpenStream {
                read: ReadMode::UntilStopped,
                ..open("db1", "db0", limited)
            },
            "stream reset by the peer with code 4",
        ),
    ])
    .execute();
}

/// A handler stuck in synchronous code cannot be stopped until it yields, but
/// its stream is reset at its deadline all the same: the opener's read ends
/// with code 7 well before the handler's 15 s escape, which outlasts the
/// read's own 10 s timeout.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.blocked")]
fn a_handler_stuck_in_synchronous_code_is_cut_at_its_deadline() {
    let short = ProtocolSpec {
        deadline_millis: Some(300),
        ..blocking()
    };
    TestCase::from_actions(vec![
        serving("db0", vec![short.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", short, "s"),
        ReadKeptStream {
            stream: "s".into(),
            expected_error: Some("stream reset by the peer with code 7".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        UnblockStreamHandlers::default().into(),
    ])
    .execute();
}

/// A handler blocked writing to an opener that stopped reading is cut at its
/// deadline too: once the opener reads again, only what was in flight at the
/// deadline arrives, then the reset.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.unread")]
fn a_handler_flooding_an_opener_that_does_not_read_is_cut_at_its_deadline() {
    let flood = ProtocolSpec {
        deadline_millis: Some(300),
        ..protocol("/test/flood/1", Handler::Flood)
    };
    TestCase::from_actions(vec![
        serving("db0", vec![flood.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", flood, "s"),
        // The opener reads nothing past the deadline, so the handler's write
        // is blocked on the stream's window when the deadline fires.
        Wait {
            millis: Some(1_000),
            ..Default::default()
        }
        .into(),
        ReadKeptStream {
            stream: "s".into(),
            // The window and receive queue in flight at the deadline fit;
            // a flood that went on does not.
            limit: Some(4 << 20),
            expected_error: Some("stream reset by the peer with code 7".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.revocation")]
fn denying_a_peer_cuts_its_open_streams() {
    let stuck = protocol("/test/stuck/1", Handler::Stuck);
    TestCase::from_actions(vec![
        serving("db0", vec![stuck.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", stuck, "s"),
        DenyStreamPeer {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        cut("db1", "s"),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.shutdown")]
fn closing_the_serving_node_cuts_its_open_streams() {
    let stuck = protocol("/test/stuck/1", Handler::Stuck);
    TestCase::from_actions(vec![
        serving("db0", vec![stuck.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", stuck, "s"),
        Close {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        cut("db1", "s"),
    ])
    .execute();
}

/// An upload-only opener that finishes after the serving node cancelled its
/// stream at the handler's deadline is told the finish failed: the handler
/// never took what it sent.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.finish")]
fn a_finish_after_the_handler_was_cut_at_its_deadline_fails() {
    let short = ProtocolSpec {
        deadline_millis: Some(300),
        ..protocol("/test/short/1", Handler::Stuck)
    };
    TestCase::from_actions(vec![
        serving("db0", vec![short.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", short, "s"),
        ReadKeptStream {
            stream: "s".into(),
            finish: true,
            expected_error: Some("finish failed: stream reset by the peer with code 7".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// A handler that returns before reading its opener's stream to the end
/// took what it needed: the opener's finish after that holds.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.finish")]
fn a_finish_after_the_handler_returned_holds() {
    let returns = protocol("/test/returns/1", Handler::Returns);
    TestCase::from_actions(vec![
        serving("db0", vec![returns.clone()]),
        serving("db1", Vec::new()),
        kept("db1", "db0", returns, "s"),
        ReadKeptStream {
            stream: "s".into(),
            finish: true,
            expected_data: json!({ "finished": true }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
