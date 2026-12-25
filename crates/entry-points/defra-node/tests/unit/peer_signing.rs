//! A peer signs its own writes on the stream of its call, below the client.
//! Every wait has a deadline and none sleeps; what a refused or cut session
//! left is read on the target once its stream has ended.

use acp::nac::NodePermission;
use db::block::builder::{ClientCreateSignatures, ClientDeleteSignatures, ClientUpdateSignatures};
use db::stream::signing::update;
use defra_p2p_adapter::rpc::frame::Failure;
use defra_p2p_adapter::rpc::{CallError, RpcClient};
use query::txn::WriteOutcome;
use query::{QueryRequest, QueryResponse};
use serde_json::{json, Value};

use super::peer_streams::{nac_off, owner, plain, refused, target, within, Owner};
use super::*;

pub(super) const CREATE: &str =
    "mutation($input: [UsersMutationInputArg!]) { add_Users(input: $input) { _docID } }";
const UPDATE: &str = "mutation($id: [ID!], $input: UsersMutationInputArg!) { \
                      update_Users(docID: $id, input: $input) { _docID } }";
const DELETE: &str = "mutation($id: ID!) { delete_Users(docIDs: [$id]) { _docID } }";
const NO_DID: &str = "client signing requires an authenticated DID";
const NOT_CALLERS: &str =
    "the public key is not the caller's: client signing signs with the caller's own key";

fn did(of: &Owner) -> identity::Did {
    identity::Did::new(of.did.clone()).unwrap()
}

/// A target that serves under node access control, owned by `owner`, and a
/// callers `peer` and `other` that may write to it, signing their own writes.
pub(super) struct Fixture {
    pub(super) owner: Owner,
    pub(super) peer: Owner,
    pub(super) other: Owner,
    /// May read and see collections, and so may not update.
    reader: Owner,
    pub(super) target: Node,
    pub(super) caller: Node,
    pub(super) address: String,
}

impl Fixture {
    pub(super) async fn new() -> Self {
        let (owner, peer, other, reader) = (owner(), owner(), owner(), owner());
        let (target, caller) = (target(&owner).await, plain(true).await);
        target
            .add_collection("type Users { name: String }")
            .await
            .unwrap();
        for caller in [&peer, &other] {
            for permission in [
                NodePermission::DocumentRead,
                NodePermission::DocumentUpdate,
                NodePermission::DocumentDelete,
                NodePermission::CollectionGet,
            ] {
                let granted = target
                    .nac_manager()
                    .add_permission_grant(&did(&owner), &did(caller), permission)
                    .await;
                granted.unwrap();
            }
        }
        for permission in [NodePermission::DocumentRead, NodePermission::CollectionGet] {
            let granted = target
                .nac_manager()
                .add_permission_grant(&did(&owner), &did(&reader), permission)
                .await;
            granted.unwrap();
        }
        let address = wait_for_listen_addr(&target).await;
        Self {
            owner,
            peer,
            other,
            reader,
            target,
            caller,
            address,
        }
    }

    fn client(&self, who: &Owner) -> RpcClient {
        let token = who.token(&self.address, 600);
        self.caller.peer_client(&self.address, Some(token)).unwrap()
    }

    pub(super) fn schema(&self) -> schema::CollectionVersion {
        self.target.get_collection("Users").unwrap().unwrap()
    }

    /// What the target holds, read as its owner.
    pub(super) async fn names(&self) -> Vec<String> {
        let read =
            QueryRequest::new("query { Users { name } }").with_identity(Some(did(&self.owner)));
        let response = self.target.execute_request(read).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let users = response.data.unwrap()["Users"].clone();
        let mut names: Vec<String> = users
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    async fn history(&self, doc_id: &str) -> QueryResponse {
        let request = update::history_request(doc_id).with_identity(Some(did(&self.owner)));
        let response = self.target.execute_request(request).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        response
    }

    /// Every version of the document is signed by the peer, never by the
    /// target, and so is every block that carries a signature.
    async fn signed_by_peer(&self, doc_id: &str) {
        let response = self.history(doc_id).await;
        let commits = response.data.unwrap()["_commits"].clone();
        let commits = commits.as_array().unwrap();
        assert!(!commits.is_empty());
        let mut versions = 0;
        for commit in commits {
            let cid = commit["cid"].as_str().unwrap();
            let is_version = commit["fieldName"] == "_C";
            versions += usize::from(is_version);
            if is_version || !commit["signature"].is_null() {
                let signer = self.target.verified_block_signer_did(cid).await.unwrap();
                assert_eq!(signer, self.peer.did, "block {cid}");
                assert_ne!(signer, self.owner.did);
            }
        }
        assert!(versions > 0, "no version of {doc_id}");
    }

    pub(super) async fn finish(self) {
        self.caller.shutdown().await.unwrap();
        self.target.shutdown().await.unwrap();
    }
}

pub(super) fn graph(fixture: &Fixture, input: &Value, whose: &Owner) -> ClientCreateSignatures {
    let crdts = storage::Crdts::default();
    ClientCreateSignatures::from_input(&crdts, &fixture.schema(), input, &whose.signing()).unwrap()
}

fn create(input: &Value) -> QueryRequest {
    QueryRequest::new(CREATE).with_variables(json!({ "input": input }))
}

fn failure(error: CallError) -> Failure {
    refused(error)
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_peer_creates_updates_and_deletes_with_its_own_signature() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let client = fixture.client(&fixture.peer);
            let signing = fixture.peer.signing();
            let schema = fixture.schema();
            let crdts = storage::Crdts::default();

            let input = json!({ "name": "Ada" });
            let mut created = graph(&fixture, &input, &fixture.peer);
            let doc_id = created.doc_id().to_owned();
            let response = within(
                "the create",
                client.client_sign(create(&input), None, &mut created),
            )
            .await
            .unwrap();
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert_eq!(response.data.unwrap()["add_Users"][0]["_docID"], doc_id);
            assert_eq!(fixture.names().await, ["Ada"]);
            fixture.signed_by_peer(&doc_id).await;

            let patch = json!({ "name": "Grace" });
            let history = fixture.history(&doc_id).await;
            let snapshot = update::snapshot_from_response(&schema, &doc_id, &history).unwrap();
            let mut updated = ClientUpdateSignatures::from_input(
                &crdts, &schema, &doc_id, &patch, &snapshot, &signing,
            )
            .unwrap();
            let request =
                QueryRequest::new(UPDATE).with_variables(json!({ "id": doc_id, "input": patch }));
            let response = within(
                "the update",
                client.client_sign(request, None, &mut updated),
            )
            .await
            .unwrap();
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert_eq!(fixture.names().await, ["Grace"]);
            fixture.signed_by_peer(&doc_id).await;

            let history = fixture.history(&doc_id).await;
            let snapshot = update::snapshot_from_response(&schema, &doc_id, &history).unwrap();
            let mut deleted =
                ClientDeleteSignatures::from_snapshot(&schema, &doc_id, &snapshot, &signing)
                    .unwrap();
            let request = QueryRequest::new(DELETE).with_variables(json!({ "id": doc_id }));
            let response = within(
                "the delete",
                client.client_sign(request, None, &mut deleted),
            )
            .await
            .unwrap();
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_signed_write_in_a_transaction_is_kept_by_its_commit_and_only_its_openers() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let client = fixture.client(&fixture.peer);
            let txn = client.begin_transaction(false).await.unwrap();
            let input = json!({ "name": "Ada" });
            let mut theirs = graph(&fixture, &input, &fixture.other);
            let joined = fixture
                .client(&fixture.other)
                .client_sign(create(&input), Some(txn), &mut theirs)
                .await;
            let response = joined.expect("the answer is the peer's, as for any write");
            assert_eq!(response.errors[0].message, "transaction not found");
            assert!(response.data.is_none() && !theirs.is_complete());

            let mut graph = graph(&fixture, &input, &fixture.peer);
            let doc_id = graph.doc_id().to_owned();
            let response = within(
                "the create",
                client.client_sign(create(&input), Some(txn), &mut graph),
            )
            .await
            .unwrap();
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert!(
                fixture.names().await.is_empty(),
                "it is in the transaction until the peer commits it"
            );
            client.commit_transaction(txn).await.unwrap();
            assert_eq!(fixture.names().await, ["Ada"]);
            fixture.signed_by_peer(&doc_id).await;

            let txn = client.begin_transaction(false).await.unwrap();
            let input = json!({ "name": "Grace" });
            let mut dropped = ClientCreateSignatures::from_input(
                &storage::Crdts::default(),
                &fixture.schema(),
                &input,
                &fixture.peer.signing(),
            )
            .unwrap();
            let response = within(
                "the second create",
                client.client_sign(create(&input), Some(txn), &mut dropped),
            )
            .await
            .unwrap();
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            client.discard_transaction(txn).await.unwrap();
            assert_eq!(fixture.names().await, ["Ada"]);
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_key_that_is_not_the_callers_signs_nothing() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let stranger = owner();
            let client = fixture.client(&fixture.peer);
            let input = json!({ "name": "Ada" });

            // The caller's token, someone else's key.
            let mut theirs = graph(&fixture, &input, &stranger);
            let refusal = failure(
                client
                    .client_sign(create(&input), None, &mut theirs)
                    .await
                    .expect_err("another's key is refused"),
            );
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (400, NOT_CALLERS)
            );

            assert!(fixture.names().await.is_empty());
            fixture.finish().await;
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_caller_the_target_does_not_know_or_serve_signs_nothing() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let fixture = Fixture::new().await;
            let stranger = owner();
            let input = json!({ "name": "Ada" });
            let mut unsent = graph_for(&fixture, &input);

            let anonymous = fixture.caller.peer_client(&fixture.address, None).unwrap();
            let refusal = failure(
                anonymous
                    .client_sign(create(&input), None, &mut unsent)
                    .await
                    .expect_err("no token, no signing"),
            );
            assert_eq!((refusal.status, refusal.message.as_str()), (401, NO_DID));

            let mut strangers = ClientCreateSignatures::from_input(
                &storage::Crdts::default(),
                &fixture.schema(),
                &input,
                &stranger.signing(),
            )
            .unwrap();
            let refusal = failure(
                fixture
                    .client(&stranger)
                    .client_sign(create(&input), None, &mut strangers)
                    .await
                    .expect_err("a caller without permission signs nothing"),
            );
            assert_eq!(refusal.status, 401);
            assert!(
                refusal
                    .message
                    .contains("not authorized to perform operation"),
                "{refusal}"
            );
            assert!(fixture.names().await.is_empty());

            // Reading is no reason to write: signing needs `update-document`.
            let mut readers = graph(&fixture, &input, &fixture.reader);
            let refusal = failure(
                fixture
                    .client(&fixture.reader)
                    .client_sign(create(&input), None, &mut readers)
                    .await
                    .expect_err("a reader signs nothing"),
            );
            assert_eq!(refusal.status, 401);
            assert!(
                refusal
                    .message
                    .ends_with(NodePermission::DocumentUpdate.as_str()),
                "{refusal}"
            );
            assert!(fixture.names().await.is_empty());

            // A node that does not serve peers refuses before it asks anything.
            let off = plain(false).await;
            let address = wait_for_listen_addr(&off).await;
            let client = fixture
                .caller
                .peer_client(&address, Some(fixture.peer.token(&address, 600)))
                .unwrap();
            let mut graph = graph_for(&fixture, &input);
            let refusal = failure(
                client
                    .client_sign(create(&input), None, &mut graph)
                    .await
                    .expect_err("NAC is off"),
            );
            assert_eq!(
                (refusal.status, refusal.message.as_str()),
                (nac_off().status, nac_off().message.as_str())
            );
            assert_eq!(refusal.outcome, Some(WriteOutcome::Aborted));
            assert!(!graph.is_complete(), "no wave was asked of the caller");
            off.shutdown().await.unwrap();
            fixture.finish().await;
        })
        .unwrap()
}

fn graph_for(fixture: &Fixture, input: &Value) -> ClientCreateSignatures {
    graph(fixture, input, &fixture.peer)
}
