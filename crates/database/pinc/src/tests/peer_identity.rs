//! A peer-identity challenge whose token is BLS12-381.

use std::sync::Arc;

use futures::FutureExt as _;

use super::run;
use crate::command::Command;
use crate::fetch_stats::FetchStats;
use crate::services;
use crate::transport::PincTransport;
use crate::PeerSeeds;
use p2p::access::ReplicatorRegistry;
use p2p::message::IdentityResponse;
use p2p::rt::{self, mpsc, oneshot};
use p2p::transport::{P2PTransport, PeerId};

#[test]
#[mantra_macros::req_test("defra.acp.bls_identity.other_verifiers")]
fn a_bls_identity_token_is_a_transport_error() {
    run(async {
        let (commands, mut inbox) = mpsc::channel(1);
        let (running, stopped) = oneshot::channel::<()>();
        let transport = PincTransport::new(
            (commands, stopped.shared()),
            &PeerSeeds::from_arrays([7; 32], [8; 32]),
            Arc::new(ReplicatorRegistry::new()),
            Arc::new(crate::topics::PublishCounters::default()),
            Arc::new(FetchStats::default()),
        )
        .unwrap();
        let token = identity::testing::token(transport.local_peer_id().as_str());
        let body = crate::wire::encode(&IdentityResponse::success("challenge", token.into_bytes()))
            .unwrap();
        let answered = rt::spawn(async move {
            let Command::Request { tag, reply, .. } = inbox.recv().await.expect("a challenge")
            else {
                panic!("the identity challenge is a request");
            };
            assert_eq!(tag, services::STREAM_IDENTITY);
            reply.send(Ok(body)).ok();
        });

        let error = transport
            .get_peer_identity(&PeerId::new("remote".into()))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "transport error: peer identity token rejected: Bls12381 is not supported for identity operations"
        );
        answered.await;
        drop(running);
    });
}
