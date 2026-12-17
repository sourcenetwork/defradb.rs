//! The client's side of a session: it starts only the mutation its graph
//! approves, and reports a transport limit without naming one.

use bytes::Bytes;
use futures::channel::mpsc;
use futures::SinkExt;

use super::{converse, ClientSigningError, SignedGraph, SignedRequest};
use crate::stream::Duplex;
use query::executor::QueryRequest;

/// How a test socket reports its closed channel.
type Closed = fn(mpsc::SendError) -> crate::stream::FrameError;

/// A graph that approves no mutation at all.
struct ApprovesNothing;

impl SignedGraph for ApprovesNothing {
    fn public_key_hex(&self) -> &str {
        "00"
    }

    fn doc_ids(&self) -> impl Iterator<Item = &str> {
        std::iter::empty()
    }

    fn is_complete(&self) -> bool {
        true
    }

    fn respond(&mut self, _: &[Bytes]) -> crate::Result<Vec<Vec<u8>>> {
        Err(ClientSigningError::Incomplete.into())
    }

    fn response_key(&self, _: &QueryRequest) -> Option<String> {
        None
    }
}

/// A request checked against a graph that approves `add_User`, then handed to
/// `converse` with a different graph.
fn approved_request() -> SignedRequest {
    struct ApprovesAddUser;

    impl SignedGraph for ApprovesAddUser {
        fn public_key_hex(&self) -> &str {
            "00"
        }

        fn doc_ids(&self) -> impl Iterator<Item = &str> {
            std::iter::empty()
        }

        fn is_complete(&self) -> bool {
            true
        }

        fn respond(&mut self, _: &[Bytes]) -> crate::Result<Vec<Vec<u8>>> {
            Err(ClientSigningError::Incomplete.into())
        }

        fn response_key(&self, _: &QueryRequest) -> Option<String> {
            Some("add_User".to_owned())
        }
    }

    SignedRequest::new(
        QueryRequest::new("mutation { add_User(input: {name: \"Ann\"}) { _docID } }"),
        None,
        &ApprovesAddUser,
    )
    .expect("the approving graph accepts the mutation")
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.waves")]
fn a_graph_that_does_not_approve_the_request_sends_no_start() {
    let (to_server, mut from_client) = mpsc::unbounded();
    let (_to_client, from_server) = mpsc::unbounded();
    let closed: Closed = |error| crate::stream::FrameError::Connection(error.to_string());
    let mut socket = Duplex::new(to_server.sink_map_err(closed), from_server);
    let mut graph = ApprovesNothing;
    let error =
        futures_lite::future::block_on(converse(&mut socket, approved_request(), &mut graph));
    assert!(
        matches!(
            error,
            Err(crate::Error::ClientSigning(
                ClientSigningError::InputMismatch
            ))
        ),
        "{error:?}"
    );
    drop(socket);
    assert!(
        from_client.try_recv().is_err(),
        "nothing was sent before the graph refused the request"
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.waves")]
fn a_transport_limit_is_reported_without_naming_a_size() {
    let message = ClientSigningError::MessageTooLarge.to_string();
    assert!(!message.contains("16 MiB"), "{message}");
    assert!(message.contains("may have completed"), "{message}");
}
