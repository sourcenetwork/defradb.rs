//! The operations on collections, indexes, lenses, views, access control and the
//! P2P network over P2P: the core refuses a peer's call by itself while node
//! access control is off.

use super::*;
use defra_core::{RequestContext, P2P_API_REFUSED};
use defra_p2p_adapter::rpc::frame::{Failure, Operation, Truncation};
use defra_p2p_adapter::rpc::{CallError, RpcService, VERA_NEEDS_SIGNATURE};
use query::txn::WriteOutcome;

use super::peer_calls::{operations, CALLER};
use defra_p2p_adapter::rpc::access::Access;
use defra_p2p_adapter::rpc::network::NetworkOperation;
use defra_p2p_adapter::rpc::node::NodeOperation;

/// Whether the operation runs in the transaction a call names; one that does
/// not refuses a call that names one. A history prune is refused by the core,
/// before it asks for any permission, as it is over HTTP.
fn runs_in_transaction(operation: &Operation) -> bool {
    match operation {
        Operation::Access(operation) => operation.runs_in_transaction(),
        Operation::Network(_) | Operation::Node(_) | Operation::StoreBackup(_) => false,
        Operation::CollectionExists { .. }
        | Operation::DeleteCollectionVersions { .. }
        | Operation::DeleteCollections { .. }
        | Operation::ListActions
        | Operation::GcDownsampleHistories { .. }
        | Operation::PruneHistory { .. }
        | Operation::TruncateCollection { .. }
        | Operation::BeginTransaction { .. } => false,
        Operation::Graphql { .. }
        | Operation::CommitTransaction
        | Operation::DiscardTransaction
        | Operation::TransactionOutcome
        | Operation::AddCollection { .. }
        | Operation::GetCollections { .. }
        | Operation::PatchCollections { .. }
        | Operation::SetActiveCollection { .. }
        | Operation::PurgeDocuments { .. }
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
        | Operation::RefreshViews { .. } => true,
    }
}

pub(super) fn service(node: &Node) -> RpcService {
    RpcService {
        database: node.database().clone(),
        executor: node.runner().clone(),
        client: std::sync::Arc::new(db::DbClient::new(
            node.txn_registry().clone(),
            node.document_acp(),
            query::QueryLimits::default(),
        )),
        p2p: node.p2p_system().unwrap().ops().clone(),
        local_peer_id: "local".into(),
        signed_writes_only: false,
        collection_management: true,
        query_limits: query::QueryLimits::default(),
        node_options: None,
        node_identity_did: None,
        purge: None,
        backup_limits: db::client::serve::BackupLimits::default(),
    }
}

/// Whether the operation is refused without a transaction.
fn needs_transaction(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::CommitTransaction
            | Operation::DiscardTransaction
            | Operation::TransactionOutcome
            | Operation::Access(Access::OwnDocuments(_) | Access::ChangeSourcePermission(_))
    )
}

/// What the core answers `operation` called as a peer, in the transaction
/// `txn` names when it does.
pub(super) async fn run(
    service: &RpcService,
    operation: &Operation,
    txn: Option<String>,
) -> Result<Vec<u8>, Failure> {
    // An access control operation may ask who calls before it reaches the core.
    let identity = matches!(operation, Operation::Access(_)).then(|| CALLER.to_owned());
    let marked = RequestContext::default()
        .with_remote_peer("peer")
        .with_identity(identity);
    service.run_in_core(&marked, txn, operation.clone()).await
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving.enable")]
fn the_core_refuses_every_operation_by_itself_while_access_control_is_off() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(false)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = service(&node);
            let began = node
                .runner()
                .begin_txn_as(&RequestContext::ambient(), false)
                .await
                .unwrap();
            for operation in operations() {
                let transaction_operation = needs_transaction(&operation);
                let outside = match transaction_operation {
                    true => Some(began.as_str().to_owned()),
                    false => None,
                };
                let refusal = run(&service, &operation, outside).await.unwrap_err();
                assert_eq!(
                    refusal,
                    Failure::new(403, P2P_API_REFUSED),
                    "{operation:?} outside a transaction"
                );
                if runs_in_transaction(&operation) && !transaction_operation {
                    let inside = run(&service, &operation, Some(began.as_str().to_owned()))
                        .await
                        .unwrap_err();
                    assert_eq!(
                        inside,
                        Failure::new(403, P2P_API_REFUSED),
                        "{operation:?} in a transaction"
                    );
                }
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

fn access_permission(operation: &Access) -> Option<&'static str> {
    match operation {
        // Setting up what is on changes nothing, two need a transaction, and
        // a collection without a policy has no relationships to ask about.
        Access::EnableNodeAcp { .. }
        | Access::OwnDocuments(_)
        | Access::HasDocRelationship(_)
        | Access::ListDocRelationships { .. }
        | Access::ChangeSourcePermission(_) => None,
        Access::AddPolicy { .. } => Some("add-dac-policy"),
        Access::ListPolicies
        | Access::GetPolicy { .. }
        | Access::DocumentAcpStatus
        | Access::DecideDocAccess(_) => Some("get-dac-status"),
        Access::AddDocRelationship(_) | Access::AddDocRelationships(_) => Some("add-dac-relation"),
        Access::DeleteDocRelationship(_) => Some("delete-dac-relation"),
        Access::NodeAcpStatus | Access::ExplainNodeAcp { .. } => Some("get-nac-status"),
        Access::DisableNodeAcp => Some("disable-nac"),
        Access::ReEnableNodeAcp => Some("re-enable-nac"),
        Access::AddNodeRelationship(_)
        | Access::AddNodeRelationships(_)
        | Access::AddCollectionRelationship(_) => Some("add-nac-relation"),
        Access::DeleteNodeRelationship(_) | Access::DeleteCollectionRelationship(_) => {
            Some("delete-nac-relation")
        }
    }
}

fn network_permission(operation: &NetworkOperation) -> &'static str {
    match operation {
        NetworkOperation::PeerInfo
        | NetworkOperation::ShareableAddress
        | NetworkOperation::SyncStatus
        | NetworkOperation::PeerDetails { .. } => "get-p2p-peer-info",
        NetworkOperation::ActivePeers => "get-p2p-active-peers",
        NetworkOperation::Connect { .. } => "connect-p2p-peer",
        NetworkOperation::Disconnect { .. } => "disconnect-p2p-peer",
        NetworkOperation::ListReplicators => "list-p2p-replicator",
        NetworkOperation::AddReplicator { .. } => "add-p2p-replicator",
        NetworkOperation::DeleteReplicator { .. } => "delete-p2p-replicator",
        NetworkOperation::ListP2pCollections => "list-p2p-collection",
        NetworkOperation::AddP2pCollections { .. } => "add-p2p-collection",
        NetworkOperation::DeleteP2pCollections { .. } => "delete-p2p-collection",
        NetworkOperation::SyncBranchableCollection { .. } => "sync-p2p-branchable-collection",
        NetworkOperation::SyncCollectionVersions { .. } => "sync-p2p-collection-versions",
        NetworkOperation::ListP2pDocuments => "list-p2p-document",
        NetworkOperation::AddP2pDocuments { .. } => "add-p2p-document",
        NetworkOperation::DeleteP2pDocuments { .. } => "delete-p2p-document",
        NetworkOperation::SyncDocuments { .. } => "sync-p2p-documents",
    }
}

fn node_permission(operation: &NodeOperation) -> Option<&'static str> {
    match operation {
        // They ask for none of their own: each checks that node access
        // control is on, and a batch is never started or signed.
        NodeOperation::Version
        | NodeOperation::Options
        | NodeOperation::Identity
        | NodeOperation::VerifyBatch(_)
        | NodeOperation::StartBatch
        | NodeOperation::SignBatch => None,
        NodeOperation::Schema => Some("get-collection"),
        NodeOperation::StorageStats { .. } | NodeOperation::Dump => Some("read-document"),
        NodeOperation::SignedBlock { .. } | NodeOperation::VerifyBlockSignature { .. } => {
            Some("verify-signature")
        }
        // Changing a document reads its collection first, as Go orders it.
        NodeOperation::Purge => Some("get-collection"),
    }
}

/// The node permission the core asks for before it runs `operation`; none for
/// an operation that asks for none of its own.
fn permission(operation: &Operation) -> Option<&'static str> {
    match operation {
        Operation::Graphql { .. }
        | Operation::BeginTransaction { .. }
        | Operation::CommitTransaction
        | Operation::DiscardTransaction
        | Operation::TransactionOutcome => None,
        Operation::AddCollection { .. }
        | Operation::PatchCollections { .. }
        | Operation::SetActiveCollection { .. }
        | Operation::DeleteCollectionVersions { .. }
        | Operation::DeleteCollections { .. } => Some("patch-collection"),
        Operation::GetCollections { .. }
        | Operation::TruncateCollection { .. }
        | Operation::PurgeDocuments { .. }
        | Operation::CollectionExists { .. }
        | Operation::PruneHistory { .. }
        | Operation::ListIndexes {
            collection: Some(_),
        }
        | Operation::CreateIndex { .. }
        | Operation::DeleteIndex { .. }
        | Operation::AddEncryptedIndex { .. }
        | Operation::ListEncryptedIndexes { .. }
        | Operation::DeleteEncryptedIndex { .. } => Some("get-collection"),
        Operation::Access(operation) => access_permission(operation),
        Operation::Network(operation) => Some(network_permission(operation)),
        Operation::Node(operation) => node_permission(operation),
        Operation::ListActions => Some("list-action"),
        Operation::ListIndexes { collection: None } => Some("list-index"),
        Operation::ListAllEncryptedIndexes => Some("list-all-encrypted-index"),
        Operation::SetMigration { .. } => Some("set-migration"),
        Operation::AddLens { .. } => Some("add-lens"),
        Operation::ListLenses => Some("list-lens"),
        Operation::AddView { .. } => Some("add-view"),
        Operation::RefreshViews { .. } => Some("refresh-view"),
        Operation::GcDownsampleHistories { .. } => Some("gc-view"),
        Operation::StoreBackup(_) => Some("backup-store"),
    }
}

/// An identity that holds no permission on a node it does not own is refused
/// by the core, whatever the operation, before anything runs.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
fn an_identity_without_the_permission_is_refused_by_every_operation_that_needs_one() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = super::peer_streams::owner();
            let node = super::peer_streams::target(&owner).await;
            node.add_collection("type Users { name: String }")
                .await
                .unwrap();
            let service = service(&node);
            let stranger = RequestContext::default()
                .with_remote_peer("peer")
                .with_identity(Some(
                    "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK".to_owned(),
                ));
            for operation in operations() {
                let Some(permission) = permission(&operation) else {
                    continue;
                };
                let refusal = service
                    .run_in_core(&stranger, None, operation.clone())
                    .await
                    .unwrap_err();
                assert_eq!(
                    refusal.message,
                    format!("not authorized to perform operation. Permission: {permission}"),
                    "{operation:?}"
                );
            }
            // Statistics tell a caller without the permission nothing of the
            // transaction it names, as over HTTP.
            let scan = Operation::Node(NodeOperation::StorageStats { versions: false });
            let refusal = service
                .run_in_core(&stranger, Some("none".to_owned()), scan)
                .await
                .unwrap_err();
            assert_eq!(
                refusal.message,
                "not authorized to perform operation. Permission: read-document"
            );
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A transaction a peer opened belongs to the identity that opened it. Another
/// identity, one that holds every permission, that names it in any operation
/// that can run in a transaction is told it does not exist, and the
/// transaction stays as its owner left it.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn another_identity_finds_no_transaction_in_any_operation_that_can_run_in_one() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = super::peer_streams::owner();
            let node = super::peer_streams::target(&owner).await;
            node.add_collection("type Users { name: String }")
                .await
                .unwrap();
            let service = service(&node);
            let marked = RequestContext::default().with_remote_peer("peer");
            let opener = marked.clone().with_identity(Some(
                "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK".to_owned(),
            ));
            let other = marked.with_identity(Some(owner.did.clone()));
            let handle = node.runner().begin_txn_as(&opener, false).await.unwrap();
            let txn = || Some(handle.as_str().to_owned());
            for operation in operations() {
                if !runs_in_transaction(&operation) {
                    continue;
                }
                let answer = service.run_in_core(&other, txn(), operation.clone()).await;
                match operation {
                    Operation::TransactionOutcome => {
                        assert_eq!(
                            answer.unwrap(),
                            br#"{"outcome":"unknown"}"#.to_vec(),
                            "{operation:?}"
                        );
                    }
                    // A GraphQL request answers its failure in its body, as over HTTP.
                    Operation::Graphql { .. } => assert_eq!(
                        answer.unwrap(),
                        br#"{"data":null,"errors":[{"message":"transaction not found"}]}"#.to_vec()
                    ),
                    // A commit also says it did not run, a purge and a view refresh say more, and
                    // listing every encrypted index answers 500 and whose documents these are 400
                    // for any failure, as over HTTP.
                    _ => {
                        let refusal = answer.expect_err(&format!(
                            "{operation:?} ran in another identity's transaction"
                        ));
                        let status = match operation {
                            Operation::ListAllEncryptedIndexes => 500,
                            Operation::Access(Access::OwnDocuments(_)) => 400,
                            _ => 404,
                        };
                        assert!(
                            refusal.status == status
                                && refusal.message.contains("transaction not found"),
                            "{operation:?}: {refusal:?}"
                        );
                    }
                }
            }
            assert_eq!(
                node.runner()
                    .txn_outcome_as(&opener, &handle)
                    .await
                    .unwrap(),
                query::txn::TransactionOutcome::Open
            );
            let graphql = Operation::Graphql {
                query: "query { __typename }".into(),
                operation_name: None,
                variables: None,
                enable_signing: None,
            };
            service.run_in_core(&opener, txn(), graphql).await.unwrap();
            service
                .run_in_core(&opener, txn(), Operation::DiscardTransaction)
                .await
                .unwrap();
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A call whose token expired after the node accepted it, within the clock
/// skew, does nothing: every operation, whatever it would have asked of the
/// core, is refused with the same answer, before it reaches the core.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.identity")]
fn every_operation_refuses_a_token_that_expired_after_it_was_accepted() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = super::peer_streams::owner();
            let node = super::peer_streams::target(&owner).await;
            node.add_collection("type Users { name: String }")
                .await
                .unwrap();
            let service = service(&node);
            let expired = RequestContext::default()
                .with_remote_peer("peer")
                .with_identity(Some(owner.did.clone()))
                .with_authorization_expiration(Some(1));
            let began = node.runner().begin_txn_as(&expired, false).await.unwrap();
            for operation in operations() {
                let transaction_operation = needs_transaction(&operation);
                let txn = match transaction_operation {
                    true => Some(began.as_str().to_owned()),
                    false => None,
                };
                let answer = service.run_in_core(&expired, txn, operation.clone()).await;
                match operation {
                    // A GraphQL request answers its failure in its body.
                    Operation::Graphql { .. } => assert!(String::from_utf8(answer.unwrap())
                        .unwrap()
                        .contains("request authorization expired before dispatch")),
                    _ => assert_eq!(
                        answer.expect_err(&format!("{operation:?} ran on an expired token")),
                        Failure::new(403, "request authorization expired before dispatch"),
                        "{operation:?}"
                    ),
                }
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// The node's executor, except that a truncate waits to be released once it
/// has started, so a test can make its caller leave while the worker holds it.
struct HeldTruncate {
    inner: std::sync::Arc<dyn query::QueryExecutor>,
    started: regolith::sync::Event,
    release: regolith::sync::Event,
}

#[async_trait::async_trait]
impl query::QueryExecutor for HeldTruncate {
    fn abandon_txn(&self, context: &RequestContext, handle: &query::TransactionHandle) {
        self.inner.abandon_txn(context, handle);
    }

    async fn execute(&self, request: query::QueryRequest) -> query::QueryResponse {
        self.inner.execute(request).await
    }

    async fn execute_in_txn(
        &self,
        request: query::QueryRequest,
        handle: &query::TransactionHandle,
    ) -> query::QueryResponse {
        self.inner.execute_in_txn(request, handle).await
    }

    async fn begin_txn(&self, readonly: bool) -> query::Result<query::TransactionHandle> {
        self.inner.begin_txn(readonly).await
    }

    async fn commit_txn(&self, handle: &query::TransactionHandle) -> query::Result<()> {
        self.inner.commit_txn(handle).await
    }

    async fn discard_txn(&self, handle: &query::TransactionHandle) -> query::Result<()> {
        self.inner.discard_txn(handle).await
    }

    async fn schema(&self) -> query::Result<String> {
        self.inner.schema().await
    }

    async fn truncate_collection_as(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&query::documents::Filter>,
    ) -> query::Result<()> {
        self.started.set();
        self.release.wait().await;
        self.inner
            .truncate_collection_as(context, name, filter)
            .await
    }
}

/// A truncate a worker has started, whose caller leaves while it is held,
/// still removes the documents and announces its completion, which follows its
/// commit, once it is released.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn an_operation_whose_caller_leaves_runs_to_its_end() {
    use futures::future::{select, Either};
    let edge = edge::testing::edge();
    edge.clone()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            node.add_collection("type Users { name: String }")
                .await
                .unwrap();
            let written = node
                .execute(r#"mutation { add_Users(input: [{ name: "Ada" }]) { name } }"#)
                .await;
            assert!(written.errors.is_empty(), "{:?}", written.errors);
            let collection_id = node
                .database()
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .collection_id()
                .to_owned();
            let held = std::sync::Arc::new(HeldTruncate {
                inner: node.runner().clone(),
                started: regolith::sync::Event::default(),
                release: regolith::sync::Event::default(),
            });
            let service = RpcService {
                executor: held.clone(),
                ..service(&node)
            };
            let mut actions = node.subscribe(&[events::EventName::ActionExecution]);
            let operation = Operation::TruncateCollection {
                name: "Users".into(),
                filter: Truncation::All,
            };

            let call = Box::pin(run(&service, &operation, None));
            match select(call, Box::pin(held.started.wait())).await {
                Either::Right((_, call)) => drop(call),
                Either::Left((answer, _)) => panic!("the truncate was not held: {answer:?}"),
            }
            held.release.set();

            let completed = async {
                loop {
                    let message = actions.recv().await.unwrap();
                    if let events::MessageData::ActionExecution(action) = &message.data {
                        if action.collection_id == collection_id
                            && action.status == defra_core::ActionStatus::COMPLETED
                        {
                            return;
                        }
                    }
                }
            };
            edge.timeout(std::time::Duration::from_secs(20), completed)
                .await
                .expect("the truncate did not run to its end once its caller had left");
            let left = node.execute("query { Users { name } }").await;
            assert_eq!(left.data.unwrap()["Users"], serde_json::json!([]));
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A request that is wrong in itself is refused as such, whatever transaction
/// the call names and whether or not the node manages collections, as the
/// HTTP route refuses it.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn a_request_wrong_in_itself_is_refused_before_its_transaction_is_read() {
    let edge = edge::testing::edge();
    edge.clone()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = RpcService {
                collection_management: false,
                ..service(&node)
            };
            let index = |text: &str| serde_json::from_str(text).unwrap();
            let valid = r#"{"Fields":[{"Name":"name"}]}"#;
            let bad_collection =
                "invalid collection name '1User': must match [A-Za-z_][A-Za-z0-9_]*";
            let no_collections = "'name' query parameter must contain at least one non-empty name";
            let refused: [(Operation, &str); 9] = [
                (
                    Operation::CreateIndex {
                        collection: "1User".into(),
                        index: index(valid),
                    },
                    bad_collection,
                ),
                (
                    Operation::CreateIndex {
                        collection: "User".into(),
                        index: index(r#"{"Fields":[]}"#),
                    },
                    "at least one field is required",
                ),
                (
                    Operation::CreateIndex {
                        collection: "User".into(),
                        index: index(r#"{"Fields":[{"Name":"1name"}]}"#),
                    },
                    "invalid field name '1name': must match [A-Za-z_][A-Za-z0-9_]*",
                ),
                (
                    Operation::ListIndexes {
                        collection: Some("1User".into()),
                    },
                    bad_collection,
                ),
                (
                    Operation::DeleteIndex {
                        collection: "1User".into(),
                        name: "by_name".into(),
                    },
                    bad_collection,
                ),
                (
                    Operation::DeleteIndex {
                        collection: "User".into(),
                        name: "by-name".into(),
                    },
                    "invalid index name 'by-name': must match [A-Za-z_][A-Za-z0-9_]*",
                ),
                (
                    Operation::TruncateCollection {
                        name: "Users".into(),
                        filter: Truncation::Matching(serde_json::Value::Null),
                    },
                    "filter is required",
                ),
                (
                    Operation::PurgeDocuments {
                        name: "Users".into(),
                        doc_ids: vec!["not a document".into()],
                    },
                    "malformed document ID",
                ),
                (
                    Operation::DeleteCollections {
                        names: vec![" ".into()],
                        active_only: false,
                    },
                    no_collections,
                ),
            ];
            for (operation, message) in refused {
                let failure = run(&service, &operation, Some("not a transaction".into()))
                    .await
                    .unwrap_err();
                assert_eq!(failure.status, 400, "{operation:?}");
                assert_eq!(failure.message, message, "{operation:?}");
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// Every block of a node in Vera mode is signed, and nothing signs a peer's.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.signing")]
fn a_node_in_vera_mode_refuses_every_schema_operation_that_writes() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = RpcService {
                signed_writes_only: true,
                ..service(&node)
            };
            for operation in operations() {
                let reads = matches!(
                    operation,
                    Operation::Graphql { .. }
                        | Operation::BeginTransaction { .. }
                        | Operation::CommitTransaction
                        | Operation::DiscardTransaction
                        | Operation::TransactionOutcome
                        | Operation::GetCollections { .. }
                        | Operation::CollectionExists { .. }
                        | Operation::ListActions
                        | Operation::ListIndexes { .. }
                        | Operation::ListEncryptedIndexes { .. }
                        | Operation::ListAllEncryptedIndexes
                        | Operation::ListLenses
                        | Operation::Access(_)
                        | Operation::Network(_)
                        | Operation::Node(_)
                        | Operation::StoreBackup(_)
                );
                let refused = Failure {
                    outcome: Some(WriteOutcome::Aborted),
                    ..Failure::new(400, VERA_NEEDS_SIGNATURE)
                };
                let result = run(&service, &operation, None).await;
                assert_eq!(result == Err(refused), !reads, "{operation:?}: {result:?}");
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn a_node_without_collection_management_refuses_it_to_peers() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = RpcService {
                collection_management: false,
                ..service(&node)
            };
            for operation in operations() {
                let manages = matches!(
                    operation,
                    Operation::CollectionExists { .. }
                        | Operation::DeleteCollectionVersions { .. }
                        | Operation::DeleteCollections { .. }
                        | Operation::PruneHistory { .. }
                        | Operation::ListActions
                );
                let refused =
                    Failure::new(503, "Collection management operations are not enabled.");
                let result = run(&service, &operation, None).await;
                assert_eq!(result == Err(refused), manages, "{operation:?}: {result:?}");
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// The switch is the HTTP configuration's: a node without one, or with one that
/// leaves it off, refuses a peer.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn a_peer_manages_collections_only_where_http_would() {
    edge::testing::edge()
        .block_on(async {
            let caller = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let embedded = || {
                Node::builder()
                    .with_development(true)
                    .with_pinc(test_p2p_config())
            };
            #[cfg_attr(not(feature = "http"), allow(unused_mut))]
            let mut targets = vec![(embedded(), false)];
            #[cfg(feature = "http")]
            for enabled in [false, true] {
                let http = crate::HttpConfig::new(0).with_collection_management(enabled);
                targets.push((embedded().with_http(http), enabled));
            }
            for (target, enabled) in targets {
                let target = target.build().await.unwrap();
                let address = wait_for_listen_addr(&target).await;
                let client = caller.peer_client(&address, None).unwrap();
                match client.call(None, Operation::ListActions).await {
                    Ok(_) => assert!(enabled, "a node with the switch off served it"),
                    Err(CallError::Refused(refusal)) => {
                        assert!(!enabled, "{refusal}");
                        let message = "Collection management operations are not enabled.";
                        assert_eq!(refusal, Failure::new(503, message));
                    }
                    Err(other) => panic!("no answer: {other}"),
                }
                target.shutdown().await.unwrap();
            }
            caller.shutdown().await.unwrap();
        })
        .unwrap()
}

/// An index that cannot be built is refused after the caller's access is
/// checked, in a transaction as outside one, to a peer and to an embedder.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.serving")]
#[mantra_macros::req_test("defra.acp.nac_core_decision")]
fn a_caller_is_refused_before_its_index_is_looked_at() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let owner = super::peer_streams::owner();
            let node = super::peer_streams::target(&owner).await;
            let owned = RequestContext::default().with_identity(Some(owner.did.clone()));
            node.database()
                .add_collection(&owned, "type Users { v: [Float32!] }")
                .await
                .unwrap();
            let (stranger, reader) = (super::peer_streams::owner(), super::peer_streams::owner());
            let did = |of: &super::peer_streams::Owner| identity::Did::new(of.did.clone()).unwrap();
            node.nac_manager()
                .add_permission_grant(
                    &did(&owner),
                    &did(&reader),
                    acp::nac::NodePermission::CollectionGet,
                )
                .await
                .unwrap();
            let index: db::client::wire::CreateIndexBody = serde_json::from_str(
                r#"{"Fields":[{"Name":"v"}],"Unique":true,"Vector":{"Dimensions":3}}"#,
            )
            .unwrap();
            let operation = Operation::CreateIndex {
                collection: "Users".into(),
                index,
            };
            let service = service(&node);
            for (caller, missing) in [(stranger, "get-collection"), (reader, "new-index")] {
                let expected =
                    format!("not authorized to perform operation. Permission: {missing}");
                let context = RequestContext::default().with_identity(Some(caller.did.clone()));
                let peer = context.clone().with_remote_peer("peer");
                let began = node.runner().begin_txn_as(&peer, false).await.unwrap();
                for txn in [None, Some(began.as_str().to_owned())] {
                    let refusal = service
                        .run_in_core(&peer, txn, operation.clone())
                        .await
                        .unwrap_err();
                    assert_eq!(refusal.message, expected);
                }
                let begun = node.runner().begin_txn_as(&context, false).await.unwrap();
                for txn in [None, Some(begun.as_str().parse().unwrap())] {
                    let refusal = node
                        .core()
                        .start_index(
                            &context.clone().with_txn(txn),
                            "Users",
                            None,
                            vec![schema::IndexedFieldDescription {
                                name: "v".into(),
                                descending: false,
                            }],
                            true,
                            Some(schema::VectorIndexDescription {
                                dimensions: 3,
                                ..Default::default()
                            }),
                            None,
                        )
                        .await
                        .unwrap_err();
                    assert!(refusal.to_string().contains(&expected), "{refusal}");
                }
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn an_operation_without_a_transaction_form_refuses_one() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = service(&node);
            for operation in operations() {
                let access = match &operation {
                    Operation::Access(access) => access,
                    Operation::Node(node) => {
                        let text = match node {
                            NodeOperation::StorageStats { .. } => {
                                "storage statistics do not run in a transaction"
                            }
                            _ => "this node operation cannot run in a transaction",
                        };
                        assert_eq!(
                            run(&service, &operation, Some("none".to_owned()))
                                .await
                                .unwrap_err(),
                            Failure::new(400, text),
                            "{operation:?}"
                        );
                        continue;
                    }
                    Operation::Network(_) => {
                        assert_eq!(
                            run(&service, &operation, Some("none".to_owned()))
                                .await
                                .unwrap_err(),
                            Failure::new(
                                400,
                                "this P2P network operation cannot run in a transaction"
                            ),
                            "{operation:?}"
                        );
                        continue;
                    }
                    _ => continue,
                };
                let (txn, refused) = match access {
                    Access::OwnDocuments(_) | Access::ChangeSourcePermission(_) => {
                        (None, "x-defradb-tx is required")
                    }
                    access if access.runs_in_transaction() => continue,
                    _ => (
                        Some("none".to_owned()),
                        "this access control operation cannot run in a transaction",
                    ),
                };
                assert_eq!(
                    run(&service, &operation, txn).await.unwrap_err(),
                    Failure::new(400, refused),
                    "{operation:?}"
                );
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A database worker never waits on the network: an operation on a remote
/// document access provider or on the P2P network runs where the call arrived,
/// and so does a node operation that reads no more of the store than its
/// permission.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.access")]
#[mantra_macros::req_test("defra.net.p2p_rpc.network")]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn an_operation_that_uses_the_network_does_not_run_on_a_database_worker() {
    use futures::FutureExt;
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            assert!(node.database().pool().is_some());
            let service = RpcService {
                signed_writes_only: true,
                ..service(&node)
            };
            // Each is answered without a wait; a worker's answer
            // would need one.
            let local = operations().into_iter().filter(|operation| {
                matches!(
                    operation,
                    Operation::Access(Access::HasDocRelationship(_))
                        | Operation::Network(NetworkOperation::SyncCollectionVersions { .. })
                        | Operation::Node(
                            NodeOperation::Version
                                | NodeOperation::Options
                                | NodeOperation::Identity
                                | NodeOperation::VerifyBatch(_)
                                | NodeOperation::StartBatch
                                | NodeOperation::SignBatch
                                | NodeOperation::Purge
                        )
                )
            });
            for operation in local {
                assert!(
                    Box::pin(run(&service, &operation, None))
                        .now_or_never()
                        .is_some(),
                    "{operation:?}"
                );
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// P2P operations that cannot check their caller run nothing for a peer.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.network")]
fn operations_that_cannot_be_bound_to_a_caller_serve_no_peer() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = RpcService {
                p2p: std::sync::Arc::new(defra_http::mock::MockP2POperations::new()),
                ..service(&node)
            };
            for operation in operations() {
                if matches!(operation, Operation::Network(_)) {
                    assert_eq!(
                        run(&service, &operation, None).await.unwrap_err(),
                        Failure::new(403, P2P_API_REFUSED),
                        "{operation:?}"
                    );
                }
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A purge handler that counts the purges it is asked for.
struct Purging {
    development: bool,
    answer: Result<(), db::client::serve::PurgeRefusal>,
    asked: std::sync::atomic::AtomicUsize,
}

impl Purging {
    fn new(
        development: bool,
        answer: Result<(), db::client::serve::PurgeRefusal>,
    ) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            development,
            answer,
            asked: Default::default(),
        })
    }

    fn asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl db::client::serve::PurgeOperations for Purging {
    fn request_purge(&self) -> Result<(), db::client::serve::PurgeRefusal> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.answer
    }

    fn development(&self) -> bool {
        self.development
    }
}

/// A peer's purge is decided as HTTP's is: the node's development mode (403),
/// collection management (503), then a handler (501). A purge that is accepted
/// is answered, and asked for once.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn a_peer_s_purge_is_refused_in_the_order_http_refuses_it() {
    use db::client::serve::{PurgeOperations, PurgeRefusal, COLLECTION_MANAGEMENT_OFF};
    use std::sync::Arc;
    const NOT_DEVELOPMENT: &str =
        "operation not permitted whilst development mode is disabled. Operation: Purge";
    const NO_HANDLER: &str = "purge needs the embedding application to wipe the store and \
                              restart the node: register a purge handler \
                              (NodeBuilder::with_purge_handler)";
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let purge = Operation::Node(NodeOperation::Purge);
            // The node's gate, whether it is in development mode, whether the
            // peer's server manages collections, and what is answered and asked.
            let cases = [
                (Some(Purging::new(true, Ok(()))), true, Ok(Vec::new()), 1),
                (
                    Some(Purging::new(false, Ok(()))),
                    true,
                    Err(Failure::new(403, NOT_DEVELOPMENT)),
                    0,
                ),
                // Development mode is decided before collection management.
                (
                    Some(Purging::new(false, Ok(()))),
                    false,
                    Err(Failure::new(403, NOT_DEVELOPMENT)),
                    0,
                ),
                (
                    Some(Purging::new(true, Ok(()))),
                    false,
                    Err(Failure::new(503, COLLECTION_MANAGEMENT_OFF)),
                    0,
                ),
                (
                    Some(Purging::new(true, Err(PurgeRefusal::NoHandler))),
                    true,
                    Err(Failure::new(501, NO_HANDLER)),
                    1,
                ),
                // No gate has no node to say it runs in development mode.
                (None, true, Err(Failure::new(403, NOT_DEVELOPMENT)), 0),
            ];
            for (index, (gate, collection_management, expected, asked)) in
                cases.into_iter().enumerate()
            {
                let service = RpcService {
                    collection_management,
                    purge: gate.clone().map(|gate| gate as Arc<dyn PurgeOperations>),
                    ..service(&node)
                };
                assert_eq!(run(&service, &purge, None).await, expected, "case {index}");
                assert_eq!(gate.map_or(0, |gate| gate.asked()), asked, "case {index}");
            }
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// What a peer is told of the node is what HTTP tells: nothing of options a
/// host never gave, the version, the schema, and the identity or `null`.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn a_peer_is_told_what_the_node_reports_of_itself_over_http() {
    use std::sync::Arc;
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            node.add_collection("type Users { name: String }")
                .await
                .unwrap();
            let ask = |service: &RpcService, operation: NodeOperation| {
                let operation = Operation::Node(operation);
                let service = service.clone();
                async move { run(&service, &operation, None).await }
            };
            let bare = service(&node);
            assert_eq!(
                ask(&bare, NodeOperation::Version).await.unwrap(),
                serde_json::to_vec(&db::client::serve::version()).unwrap()
            );
            assert_eq!(
                ask(&bare, NodeOperation::Schema).await.unwrap(),
                node.runner().schema().await.unwrap().into_bytes()
            );
            assert_eq!(
                ask(&bare, NodeOperation::Options).await.unwrap_err(),
                Failure::new(404, "node options not available")
            );
            assert_eq!(ask(&bare, NodeOperation::Identity).await.unwrap(), b"null");

            let options: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(r#"{"DisableP2P":true,"Store":{"Path":"<redacted>"}}"#)
                    .unwrap();
            let did = "did:key:zRegisteredRemote";
            let told = RpcService {
                node_options: Some(Arc::new(options.clone())),
                node_identity_did: Some(did.to_owned()),
                ..service(&node)
            };
            assert_eq!(
                ask(&told, NodeOperation::Options).await.unwrap(),
                serde_json::to_vec(&options).unwrap()
            );
            // A DID that is not a key and was never registered has no public key.
            let identity = ask(&told, NodeOperation::Identity).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&identity).unwrap(),
                serde_json::json!({ "PublicKey": null, "DID": did })
            );
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// The node signs nothing for a peer, and the batch it collects for the
/// identity the peer acts as is not the peer's to start, take or sign.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
#[mantra_macros::req_test("defra.net.p2p_rpc.signing")]
fn a_peer_s_start_and_sign_batch_leave_the_batch_the_node_collects_untouched() {
    use defra_core::batch_signing::{batch_collect_cid, batch_start, batch_take_cids};
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = service(&node);
            let caller = super::peer_streams::owner();
            let session = defra_core::signing::get_identity(&caller.did)
                .unwrap()
                .public_key_hex
                .clone();
            let context = RequestContext::default()
                .with_remote_peer("peer")
                .with_identity(Some(caller.did.clone()));
            let cid: cid::Cid = super::peer_calls::NO_BLOCK.parse().unwrap();
            batch_start(&session);
            batch_collect_cid(&session, cid);
            for operation in [NodeOperation::StartBatch, NodeOperation::SignBatch] {
                let refusal = service
                    .run_in_core(&context, None, Operation::Node(operation.clone()))
                    .await
                    .unwrap_err();
                assert_eq!(
                    refusal,
                    Failure::new(400, defra_p2p_adapter::rpc::NODE_DOES_NOT_SIGN),
                    "{operation:?}"
                );
            }
            assert_eq!(batch_take_cids(&session), Some(vec![cid]));
            node.shutdown().await.unwrap();
        })
        .unwrap()
}

/// The node scans its storage for one request at a time, whichever surface
/// asks: a scan another surface started refuses a peer's, which is served once
/// that scan ends.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.node")]
fn a_peer_s_scan_is_refused_while_another_surface_s_runs() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_development(true)
                .with_pinc(test_p2p_config())
                .build()
                .await
                .unwrap();
            let service = service(&node);
            let scan = Operation::Node(NodeOperation::StorageStats { versions: false });
            // What the HTTP route holds while it scans: the node's one slot.
            let held = node.database().storage_scan_slot().try_start().unwrap();
            assert_eq!(
                run(&service, &scan, None).await.unwrap_err(),
                Failure::new(503, "a storage statistics scan is already running")
            );
            assert_eq!(node.database().storage_scan_slot().refused(), 1);
            drop(held);
            let stats: serde_json::Value =
                serde_json::from_slice(&run(&service, &scan, None).await.unwrap()).unwrap();
            assert!(stats.get("total").is_some(), "{stats}");
            // The slot is free again after the peer's scan.
            let held = node.database().storage_scan_slot().try_start();
            assert!(held.is_some());
            node.shutdown().await.unwrap();
        })
        .unwrap()
}
