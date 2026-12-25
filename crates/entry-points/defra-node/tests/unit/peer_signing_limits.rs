//! What bounds a client-signing session at the target: how many a peer runs, and
//! what it reads before the checks and between waves. Every wait has a
//! deadline and none sleeps.

use query::txn::WriteOutcome;
use serde_json::json;

use super::peer_signing::Fixture;
use super::peer_signing_streams::{waiting, Raw};

const CREATE_INPUT: &str = "Ada";

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_peer_runs_four_signing_sessions_and_a_place_it_frees_serves_it_again() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let mut held = Vec::new();
            for _ in 0..4 {
                held.push(waiting(&fixture, 600).await);
            }
            // The place is taken before any check, so a call that would be
            // refused for its token is refused for the place.
            let input = json!({ "name": CREATE_INPUT });
            let key = fixture.peer.signing().public_key_hex.clone();
            let mut fifth = Raw::open(&fixture, None, None, &input, &key).await;
            let refusal = fifth.ends_with().await;
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (503, "client signing capacity reached")
            );
            assert_eq!(refusal.outcome, Some(WriteOutcome::Aborted));
            // A session that ends gives its place back, and the peer is served.
            let (mut first, _, _) = held.remove(0);
            first.send.finish().await.unwrap();
            assert!(first.next().await.is_none());
            let (_again, _, wave) = waiting(&fixture, 600).await;
            assert_eq!(wave.wave, 1);
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_key_in_capitals_is_not_the_key_it_spells_and_is_refused() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let input = json!({ "name": CREATE_INPUT });
            let token = fixture.peer.token(&fixture.address, 600);
            let key = fixture.peer.signing().public_key_hex.to_uppercase();
            let mut raw = Raw::open(&fixture, Some(token), None, &input, &key).await;
            let refusal = raw.ends_with().await;
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (
                    400,
                    "the public key is not valid: client signing takes an Ed25519 public key in hex"
                )
            );
            assert_eq!(refusal.outcome, Some(WriteOutcome::Aborted));
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_request_that_is_no_accepted_mutation_is_refused_as_one_before_its_key_is() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let input = json!({ "name": CREATE_INPUT });
            let token = fixture.peer.token(&fixture.address, 600);
            // The key is in capitals, and the request a query: the mutation is
            // what is refused first.
            let key = fixture.peer.signing().public_key_hex.to_uppercase();
            let mut raw = Raw::open_query(
                &fixture,
                "query { User { name } }",
                Some(token),
                None,
                &input,
                &key,
            )
            .await;
            let refusal = raw.ends_with().await;
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (
                    400,
                    "client signing takes one unencrypted mutation: a create of one or more \
                     documents, or an update or delete of a single document"
                )
            );
            assert_eq!(refusal.outcome, Some(WriteOutcome::Aborted));
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn another_identitys_key_in_capitals_is_refused_as_an_invalid_key() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let input = json!({ "name": CREATE_INPUT });
            let token = fixture.peer.token(&fixture.address, 600);
            // The refusals are in order: the key is invalid before it is the
            // wrong one.
            let key = fixture.other.signing().public_key_hex.to_uppercase();
            let mut raw = Raw::open(&fixture, Some(token), None, &input, &key).await;
            let refusal = raw.ends_with().await;
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (
                    400,
                    "the public key is not valid: client signing takes an Ed25519 public key in hex"
                )
            );
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn an_answer_far_larger_than_its_wave_needs_ends_the_session_before_it_is_read() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let (mut raw, _graph, _wave) = waiting(&fixture, 600).await;
            // The length of one mebibyte, with no body behind it: the most a
            // message may be is 16 MiB, but a wave of one block asks for less.
            raw.send
                .write_vec((1024u32 * 1024).to_be_bytes().to_vec())
                .await
                .unwrap();
            let refusal = raw.ends_with().await;
            assert_eq!(refusal.status, 413);
            assert!(
                refusal
                    .message
                    .starts_with("P2P RPC message too large: 1048576 bytes"),
                "{}",
                refusal.message
            );
            assert_eq!(refusal.outcome, Some(WriteOutcome::Aborted));
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}
