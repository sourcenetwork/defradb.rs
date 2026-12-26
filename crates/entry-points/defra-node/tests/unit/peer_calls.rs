//! The node API over P2P, below the client: raw messages, and every operation.

use super::*;
use defra_p2p_adapter::rpc::access::Access;
use defra_p2p_adapter::rpc::frame::{Call, Failure, Operation, Reply, Truncation};
use defra_p2p_adapter::rpc::network::NetworkOperation;
use defra_p2p_adapter::rpc::node::NodeOperation;
use defra_p2p_adapter::rpc::{CallError, RpcClient, StoreBackupOperation};
use defra_pinc::DefraProtocol;

const NOT_SERVED: &str = "the node API is not served over P2P while node access control is off: \
                          enable node access control on this node or start it in development mode";

async fn node(development: bool) -> Node {
    Node::builder()
        .with_development(development)
        .with_pinc(test_p2p_config())
        .build()
        .await
        .unwrap()
}

/// A document ID that names nothing, for an operation that takes one.
const NO_DOCUMENT: &str = "bae-00000000-0000-0000-0000-000000000000";

const LENS: &str =
    r#"{"SourceCollectionVersionID":"a","DestinationCollectionVersionID":"b","Lenses":[]}"#;

/// Who asks in an operation that names its caller.
pub(super) const CALLER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

/// Every access control operation, with arguments that pass the checks made
/// before the core is reached; a new one does not compile until it is listed.
fn access_operations() -> Vec<Access> {
    use db::client::wire::{
        CollectionRelationshipBody, DocDecisionBody, DocRelationshipBody, NodeRelationshipBody,
        OwnDocumentsBody,
    };
    let on_document = || DocRelationshipBody {
        collection: "Users".into(),
        doc_id: NO_DOCUMENT.into(),
        relation: "reader".into(),
        target_actor: CALLER.into(),
    };
    let on_node = || NodeRelationshipBody {
        relation: "admin".into(),
        target_actor: "*".into(),
    };
    let on_collection = || CollectionRelationshipBody {
        collection: "Users".into(),
        relation: "reader".into(),
        target_actor: CALLER.into(),
    };
    let listed = vec![
        Access::AddPolicy {
            policy: "name: test".into(),
            nonce: None,
        },
        Access::ListPolicies,
        Access::GetPolicy { id: "none".into() },
        Access::DocumentAcpStatus,
        Access::DecideDocAccess(DocDecisionBody {
            actor: CALLER.into(),
            permission: "read".into(),
            policy_id: "none".into(),
            resource_name: "users".into(),
            doc_id: NO_DOCUMENT.into(),
        }),
        Access::OwnDocuments(OwnDocumentsBody {
            collection: "Users".into(),
            doc_ids: vec![NO_DOCUMENT.into()],
        }),
        Access::AddDocRelationship(on_document()),
        Access::AddDocRelationships(vec![on_document()]),
        Access::DeleteDocRelationship(on_document()),
        Access::HasDocRelationship(on_document()),
        Access::ListDocRelationships {
            collection: "Users".into(),
            doc_id: NO_DOCUMENT.into(),
        },
        Access::NodeAcpStatus,
        Access::ExplainNodeAcp {
            subject: "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH".into(),
        },
        Access::EnableNodeAcp {
            owner_did: CALLER.into(),
        },
        Access::DisableNodeAcp,
        Access::ReEnableNodeAcp,
        Access::AddNodeRelationship(on_node()),
        Access::AddNodeRelationships(vec![on_node()]),
        Access::DeleteNodeRelationship(on_node()),
        Access::ChangeSourcePermission(query::txn::SourcePermission {
            permission: "list-index".into(),
            parent_source: None,
            subject_kind: "actor".into(),
            subject: CALLER.into(),
            delete: false,
        }),
        Access::AddCollectionRelationship(on_collection()),
        Access::DeleteCollectionRelationship(on_collection()),
    ];
    for operation in &listed {
        match operation {
            Access::AddPolicy { .. }
            | Access::ListPolicies
            | Access::GetPolicy { .. }
            | Access::DocumentAcpStatus
            | Access::DecideDocAccess(_)
            | Access::OwnDocuments(_)
            | Access::AddDocRelationship(_)
            | Access::AddDocRelationships(_)
            | Access::DeleteDocRelationship(_)
            | Access::HasDocRelationship(_)
            | Access::ListDocRelationships { .. }
            | Access::NodeAcpStatus
            | Access::ExplainNodeAcp { .. }
            | Access::EnableNodeAcp { .. }
            | Access::DisableNodeAcp
            | Access::ReEnableNodeAcp
            | Access::AddNodeRelationship(_)
            | Access::AddNodeRelationships(_)
            | Access::DeleteNodeRelationship(_)
            | Access::ChangeSourcePermission(_)
            | Access::AddCollectionRelationship(_)
            | Access::DeleteCollectionRelationship(_) => {}
        }
    }
    listed
}

/// Every operation on the P2P network, with arguments that pass the checks made
/// before the core is reached; a new one does not compile until it is listed.
fn network_operations() -> Vec<NetworkOperation> {
    let peer = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    let addresses = || vec![format!("{peer}@127.0.0.1:1")];
    let users = || vec!["Users".to_owned()];
    let documents = || vec![NO_DOCUMENT.to_owned()];
    let listed = vec![
        NetworkOperation::PeerInfo,
        NetworkOperation::ShareableAddress,
        NetworkOperation::ActivePeers,
        NetworkOperation::SyncStatus,
        NetworkOperation::PeerDetails {
            peer_id: peer.into(),
        },
        NetworkOperation::Connect {
            addresses: addresses(),
        },
        NetworkOperation::Disconnect {
            addresses: addresses(),
        },
        NetworkOperation::ListReplicators,
        NetworkOperation::AddReplicator {
            addresses: addresses(),
            collections: users(),
            filters: Default::default(),
            explicit_replay_capabilities: Vec::new(),
        },
        NetworkOperation::DeleteReplicator {
            id: peer.into(),
            collections: Vec::new(),
        },
        NetworkOperation::ListP2pCollections,
        NetworkOperation::AddP2pCollections { names: users() },
        NetworkOperation::DeleteP2pCollections { names: users() },
        NetworkOperation::SyncBranchableCollection {
            collection_id: "none".into(),
        },
        NetworkOperation::SyncCollectionVersions {
            version_ids: vec!["none".into()],
        },
        NetworkOperation::ListP2pDocuments,
        NetworkOperation::AddP2pDocuments {
            doc_ids: documents(),
        },
        NetworkOperation::DeleteP2pDocuments {
            doc_ids: documents(),
        },
        NetworkOperation::SyncDocuments {
            collection: "None".into(),
            doc_ids: documents(),
            timeout: Some("1ms".into()),
        },
    ];
    for operation in &listed {
        match operation {
            NetworkOperation::PeerInfo
            | NetworkOperation::ShareableAddress
            | NetworkOperation::ActivePeers
            | NetworkOperation::SyncStatus
            | NetworkOperation::PeerDetails { .. }
            | NetworkOperation::Connect { .. }
            | NetworkOperation::Disconnect { .. }
            | NetworkOperation::ListReplicators
            | NetworkOperation::AddReplicator { .. }
            | NetworkOperation::DeleteReplicator { .. }
            | NetworkOperation::ListP2pCollections
            | NetworkOperation::AddP2pCollections { .. }
            | NetworkOperation::DeleteP2pCollections { .. }
            | NetworkOperation::SyncBranchableCollection { .. }
            | NetworkOperation::SyncCollectionVersions { .. }
            | NetworkOperation::ListP2pDocuments
            | NetworkOperation::AddP2pDocuments { .. }
            | NetworkOperation::DeleteP2pDocuments { .. }
            | NetworkOperation::SyncDocuments { .. } => {}
        }
    }
    listed
}

/// A block ID that names nothing, for an operation that takes one.
pub(super) const NO_BLOCK: &str = "bafyreigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

/// Every operation on the node itself, with arguments that pass the checks made
/// before the core is reached; a new one does not compile until it is listed.
pub(super) fn node_operations() -> Vec<NodeOperation> {
    let listed = vec![
        NodeOperation::Version,
        NodeOperation::Schema,
        NodeOperation::Options,
        NodeOperation::Identity,
        NodeOperation::StorageStats { versions: true },
        NodeOperation::SignedBlock {
            cid: NO_BLOCK.into(),
        },
        NodeOperation::VerifyBlockSignature {
            cid: NO_BLOCK.into(),
            public_key: "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".into(),
            key_type: Some("ed25519".into()),
        },
        NodeOperation::VerifyBatch(db::client::wire::BatchVerifyBody {
            sig_type: "EdDSA".into(),
            identity: "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".into(),
            value: vec![0; 64],
            merkle_root: vec![0; 32],
            cid_count: 1,
            cids: vec![NO_BLOCK.into()],
        }),
        NodeOperation::StartBatch,
        NodeOperation::SignBatch,
        NodeOperation::Dump,
        NodeOperation::Purge,
    ];
    for operation in &listed {
        match operation {
            NodeOperation::Version
            | NodeOperation::Schema
            | NodeOperation::Options
            | NodeOperation::Identity
            | NodeOperation::StorageStats { .. }
            | NodeOperation::SignedBlock { .. }
            | NodeOperation::VerifyBlockSignature { .. }
            | NodeOperation::VerifyBatch(_)
            | NodeOperation::StartBatch
            | NodeOperation::SignBatch
            | NodeOperation::Dump
            | NodeOperation::Purge => {}
        }
    }
    listed
}

/// Every operation, with arguments that pass the checks made before the core
/// is reached; a new one does not compile until it is listed.
pub(super) fn operations() -> Vec<Operation> {
    let index = || -> db::client::wire::CreateIndexBody {
        serde_json::from_str(r#"{"Name":"by_name","Fields":[{"Name":"name"}]}"#).unwrap()
    };
    let mut listed = vec![
        Operation::Graphql {
            query: "query { __typename }".into(),
            operation_name: None,
            variables: None,
            enable_signing: None,
        },
        Operation::BeginTransaction { read_only: true },
        Operation::CommitTransaction,
        Operation::DiscardTransaction,
        Operation::TransactionOutcome,
        Operation::AddCollection {
            sdl: "type Users { name: String }".into(),
            if_missing: false,
        },
        Operation::GetCollections {
            name: Some("Users".into()),
            version_id: None,
            collection_id: None,
            get_inactive: None,
        },
        Operation::PatchCollections {
            patch: serde_json::json!([]),
            migration: None,
        },
        Operation::SetActiveCollection {
            version_id: "bafy".into(),
        },
        Operation::TruncateCollection {
            name: "Users".into(),
            filter: Truncation::All,
        },
        Operation::PurgeDocuments {
            name: "Users".into(),
            doc_ids: vec![NO_DOCUMENT.into()],
        },
        Operation::CollectionExists {
            name: "Users".into(),
        },
        Operation::DeleteCollectionVersions {
            version_ids: vec!["bafy".into()],
        },
        Operation::DeleteCollections {
            names: vec!["Users".into()],
            active_only: false,
        },
        Operation::PruneHistory {
            name: "Users".into(),
        },
        Operation::ListActions,
        Operation::CreateIndex {
            collection: "Users".into(),
            index: index(),
        },
        Operation::ListIndexes {
            collection: Some("Users".into()),
        },
        Operation::ListIndexes { collection: None },
        Operation::DeleteIndex {
            collection: "Users".into(),
            name: "by_name".into(),
        },
        Operation::AddEncryptedIndex {
            collection: "Users".into(),
            field_name: Some("name".into()),
        },
        Operation::ListEncryptedIndexes {
            collection: "Users".into(),
        },
        Operation::ListAllEncryptedIndexes,
        Operation::DeleteEncryptedIndex {
            collection: "Users".into(),
            field: "name".into(),
        },
        Operation::SetMigration {
            config: LENS.into(),
        },
        Operation::AddLens {
            lens: serde_json::from_str(LENS).unwrap(),
        },
        Operation::ListLenses,
        Operation::AddView {
            query: "Users { name }".into(),
            sdl: "type UserNames @materialized(if: false) { name: String }".into(),
            transform: None,
        },
        Operation::RefreshViews {
            name: None,
            names: None,
            version_id: None,
            collection_id: None,
            get_inactive: None,
        },
        Operation::GcDownsampleHistories { names: None },
        Operation::StoreBackup(StoreBackupOperation::Create),
        Operation::StoreBackup(StoreBackupOperation::List),
        Operation::StoreBackup(StoreBackupOperation::Purge { keep: 1 }),
    ];
    listed.extend(access_operations().into_iter().map(Operation::Access));
    listed.extend(network_operations().into_iter().map(Operation::Network));
    listed.extend(node_operations().into_iter().map(Operation::Node));
    for operation in &listed {
        match operation {
            Operation::Access(_)
            | Operation::Network(_)
            | Operation::Node(_)
            | Operation::StoreBackup(_)
            | Operation::Graphql { .. }
            | Operation::BeginTransaction { .. }
            | Operation::CommitTransaction
            | Operation::DiscardTransaction
            | Operation::TransactionOutcome
            | Operation::AddCollection { .. }
            | Operation::GetCollections { .. }
            | Operation::PatchCollections { .. }
            | Operation::SetActiveCollection { .. }
            | Operation::TruncateCollection { .. }
            | Operation::PurgeDocuments { .. }
            | Operation::CollectionExists { .. }
            | Operation::DeleteCollectionVersions { .. }
            | Operation::DeleteCollections { .. }
            | Operation::PruneHistory { .. }
            | Operation::ListActions
            | Operation::CreateIndex { .. }
            | Operation::ListIndexes { .. }
            | Operation::DeleteIndex { .. }
            | Operation::AddEncryptedIndex { .. }
            | Operation::ListEncryptedIndexes { .. }
            | Operation::ListAllEncryptedIndexes
            | Operation::DeleteEncryptedIndex { .. }
            | Operation::SetMigration { .. }
            | Operation::AddLens { .. }
            | Operation::ListLenses
            | Operation::AddView { .. }
            | Operation::RefreshViews { .. }
            | Operation::GcDownsampleHistories { .. } => {}
        }
    }
    listed
}

/// Sends `body` as a call and reads the one reply.
async fn send(from: &Node, to: &str, body: Vec<u8>) -> Reply {
    let (peer, addrs) = defra_pinc::parse_public_peer_addr(to).unwrap();
    let transport = from.p2p_system().unwrap().pinc_transport().unwrap().clone();
    let (mut send, mut recv) = transport
        .open_defra_stream(&peer, addrs, DefraProtocol::Rpc, body)
        .await
        .unwrap();
    send.finish().await.unwrap();
    let answer = recv.read_to_end(1024 * 1024).await.unwrap();
    let (length, body) = answer.split_at(4);
    assert_eq!(
        u32::from_be_bytes(length.try_into().unwrap()) as usize,
        body.len()
    );
    defra_core::cbor::from_slice(body).unwrap()
}

fn failure(reply: Reply) -> Failure {
    match reply {
        Reply::Error(failure) => failure,
        other => panic!("answered {other:?}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving.enable")]
fn every_operation_is_refused_while_access_control_is_off() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (node(false).await, node(false).await);
            let address = wait_for_listen_addr(&target).await;
            for operation in operations() {
                let call = Call {
                    version: 1,
                    token: None,
                    txn: None,
                    operation: operation.clone(),
                };
                let refusal = failure(send(&caller, &address, call.encode().unwrap()).await);
                assert_eq!(refusal, Failure::new(403, NOT_SERVED), "{operation:?}");
            }
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.protocol")]
fn a_message_that_is_not_a_call_of_this_version_runs_nothing() {
    #[derive(serde::Serialize)]
    struct Later {
        version: u32,
        workers: u32,
    }
    #[derive(serde::Serialize)]
    struct Named {
        version: u32,
        identity: &'static str,
        operation: Operation,
    }
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (node(true).await, node(true).await);
            let address = wait_for_listen_addr(&target).await;
            let later = Later {
                version: 2,
                workers: 4,
            };
            let refusal =
                failure(send(&caller, &address, defra_core::cbor::to_vec(&later).unwrap()).await);
            assert_eq!(
                refusal,
                Failure::new(
                    400,
                    "unsupported P2P RPC version 2: this node speaks version 1"
                )
            );
            let named = Named {
                version: 1,
                identity: "did:key:node",
                operation: Operation::BeginTransaction { read_only: false },
            };
            for body in [
                defra_core::cbor::to_vec(&named).unwrap(),
                b"not a call".to_vec(),
            ] {
                let refusal = failure(send(&caller, &address, body).await);
                assert_eq!(refusal.status, 400);
                assert!(
                    refusal.message.starts_with("invalid P2P RPC request: "),
                    "{refusal}"
                );
            }
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving.development")]
fn a_development_node_counts_what_it_serves_without_access_control() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (node(true).await, node(true).await);
            let address = wait_for_listen_addr(&target).await;
            let before = telemetry::p2p_rpc_unguarded_requests_count();
            let client = caller.peer_client(&address, None).unwrap();
            let id = client.begin_transaction(true).await.unwrap();
            client.discard_transaction(id).await.unwrap();
            assert!(telemetry::p2p_rpc_unguarded_requests_count() >= before + 2);
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions.bounded")]
fn a_peer_past_its_open_transactions_is_told_as_over_http() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (node(true).await, node(true).await);
            let address = wait_for_listen_addr(&target).await;
            let client = caller.peer_client(&address, None).unwrap();
            let mut last = None;
            for _ in 0..32 {
                last = Some(client.begin_transaction(true).await.unwrap());
            }
            let refusal = client.begin_transaction(true).await.unwrap_err();
            let CallError::Refused(refusal) = refusal else {
                panic!("the peer answers: {refusal:?}");
            };
            assert_eq!(refusal.status, 400);
            assert_eq!(
                refusal.message,
                "too many open transactions over P2P: at most 32 per peer and 1024 in all"
            );
            client.discard_transaction(last.unwrap()).await.unwrap();
            client.begin_transaction(true).await.unwrap();
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A node that stops says that nothing ran; so does a call that never reached
/// the peer. A read is only unanswered.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_call_without_an_answer_says_what_became_of_a_write() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (node(true).await, node(true).await);
            let address = wait_for_listen_addr(&target).await;
            let client: RpcClient = caller.peer_client(&address, None).unwrap();
            client.begin_transaction(true).await.unwrap();
            let mut events = client.events(None).await.unwrap();
            target.p2p.as_ref().unwrap().stop_serving();
            stopping(&client).await;
            assert!(
                events.next().await.is_none(),
                "an open stream is told it is complete"
            );
            let Err(CallError::Refused(refusal)) = client.events(None).await else {
                panic!("the peer answers a new stream");
            };
            assert_eq!(refusal, Failure::new(503, "node is shutting down"));
            target.shutdown().await.unwrap();
            unreachable(&client).await;
            caller.shutdown().await.unwrap();
        })
        .unwrap()
}

async fn stopping(client: &RpcClient) {
    for (query, outcome) in [
        (
            "mutation { add_Users(input: []) { _docID } }",
            Some(query::txn::WriteOutcome::Aborted),
        ),
        (
            "# A comment first.\nmutation { add_Users(input: []) { _docID } }",
            Some(query::txn::WriteOutcome::Aborted),
        ),
        ("query { __typename }", None),
    ] {
        let mut request = query::QueryRequest::new(query);
        // An empty name is no name, for the caller as for the peer.
        request.operation_name = Some(String::new());
        let error = client.execute(request, None).await.unwrap_err();
        let CallError::Refused(refusal) = error else {
            panic!("the peer answers: {error:?}");
        };
        assert_eq!(
            refusal,
            Failure {
                outcome,
                ..Failure::new(503, "node is shutting down")
            }
        );
    }
}

/// A token still taken within the clock skew acts no more once it expired.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.identity")]
fn a_token_past_its_end_begins_no_transaction() {
    edge::testing::edge()
        .block_on(async {
            let (target, caller) = (node(true).await, node(true).await);
            let address = wait_for_listen_addr(&target).await;
            let (peer, _) = defra_pinc::parse_public_peer_addr(&address).unwrap();
            let key = crypto::generate_ed25519().unwrap();
            let identity = identity::RawIdentity::from_private_key(key).unwrap();
            let token = identity::new_token(
                &identity,
                std::time::Duration::ZERO,
                Some(peer.to_string()),
                None,
            )
            .unwrap();
            let token = Some(String::from_utf8(token).unwrap());
            let client = caller.peer_client(&address, token).unwrap();
            let error = client.begin_transaction(false).await.unwrap_err();
            let CallError::Refused(refusal) = error else {
                panic!("the peer answers: {error:?}");
            };
            assert_eq!(
                refusal,
                Failure::new(403, "request authorization expired before dispatch")
            );
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A peer that is gone is never reached: a write is ruled out, a read has no
/// outcome.
async fn unreachable(client: &RpcClient) {
    for (query, outcome) in [
        (
            "mutation { add_Users(input: []) { _docID } }",
            Some(query::txn::WriteOutcome::Aborted),
        ),
        ("query { __typename }", None),
    ] {
        let error = client
            .execute(query::QueryRequest::new(query), None)
            .await
            .unwrap_err();
        assert!(
            matches!(&error, CallError::Unreachable { outcome: found, .. } if *found == outcome),
            "{error:?}"
        );
        assert!(error.to_string().starts_with("could not reach peer "));
    }
}

/// Appends what is logged to a shared text.
#[derive(Clone, Default)]
struct Logged(std::sync::Arc<regolith::sync::Atom<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        self.0.rcu(|logged| [logged, line].concat());
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving.off_warning")]
fn a_node_says_at_its_start_whom_it_serves() {
    for (development, warning) in [
        (
            false,
            "node access control is off: the node API is not served over P2P until it is enabled",
        ),
        (
            true,
            "development mode: the node API is served over P2P to every peer without node access \
             control",
        ),
    ] {
        let logged = Logged::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        workers::block_on(async {
            node(development).await.shutdown().await.unwrap();
        })
        .unwrap();
        let text = String::from_utf8(logged.0.load_clone()).unwrap();
        assert_eq!(text.matches(warning).count(), 1, "{text}");
    }
}
