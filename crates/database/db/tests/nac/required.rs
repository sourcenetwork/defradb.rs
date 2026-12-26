//! A request that requires node access control
//! (`RequestContext::with_node_acp_required`) is refused at every node access
//! decision while it is off, in a transaction and outside one, and decided as
//! any other request while it is on.
//!
//! Issue: #4753.

use std::sync::Arc;

use acp::nac::NodePermission;
use acp::PersistentZanzibarStore;
use db::txn::registry::DbTransactionRegistry;
use db::{DbOptions, NacCaller, NacConfig, NacManager, DB};
use defra_core::{RequestContext, TxnId, P2P_MANAGEMENT_REFUSED};
use identity::{Did, Identity as _};
use query::txn::{TransactionHandle, TransactionRegistry};
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::CollectionSelector;
use storage::RegolithStore;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const STRANGER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const SDL: &str = "type Note { body: String }";
/// The ways a transaction is committed.
const COMMITS: [&str; 4] = ["commit", "detached", "unless told", "confirmed"];

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

fn acting(value: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(value.to_owned()))
}

fn requiring(value: &str) -> RequestContext {
    acting(value).with_node_acp_required()
}

/// What node access control is when a request arrives.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Nac {
    /// The database has no node access control at all.
    Missing,
    /// It was never set up.
    NotSetUp,
    /// It was set up, then disabled.
    Disabled,
    On,
}

struct Node {
    node_did: String,
    db: Arc<DB>,
    nac: Option<Arc<NacManager>>,
    zanzibar: Arc<PersistentZanzibarStore>,
    registry: Arc<DbTransactionRegistry>,
    runner: Arc<QueryRunner>,
    dac: Arc<dyn acp::DocumentACP>,
    relationships: db::DocumentRelationships,
}

/// A node holding the collection `Note` with one document, whose node access
/// control is then as `state` says.
async fn node(state: Nac, development: bool) -> Node {
    node_with(state, development, None).await
}

async fn node_with(state: Nac, development: bool, gate: Option<Arc<DisableAtCommit>>) -> Node {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let identity =
        identity::RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap()).unwrap();
    let node_did = identity.did().unwrap().to_string();
    let mut options = DbOptions::new()
        .with_development(development)
        .with_node_identity(identity);
    if let Some(gate) = gate {
        options = options.with_commit_gate(gate);
    }
    let db = Arc::new(DB::from_arc_with_options(store.clone(), options).unwrap());
    let zanzibar = Arc::new(PersistentZanzibarStore::from_store(store));
    let nac = (state != Nac::Missing)
        .then(|| Arc::new(NacManager::new_bound(zanzibar.clone(), NacConfig::new())));
    if let Some(nac) = &nac {
        nac.initialize(None).await.unwrap();
        db.set_nac_manager(nac.clone());
    }
    let dac: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(zanzibar.clone()));
    db.set_document_acp(dac.clone());
    db.set_dac_policies(Arc::new(db::DacPolicies::local(zanzibar.clone())));
    let registry = Arc::new(DbTransactionRegistry::new(db.clone()));
    let runner = Arc::new(
        QueryRunner::with_arc_registry_and_provider(
            db::LensedAutoCommitFetcher::new(db.clone()),
            db::DbCollectionProvider::new_arc(db.clone()),
            registry.clone(),
        )
        .with_mutator(Arc::new(db::AutoCommitMutator::new(db.clone())))
        .with_acp(dac.clone()),
    );
    let node = Node {
        node_did,
        db,
        nac,
        zanzibar,
        relationships: db::DocumentRelationships::new(registry.clone(), dac.clone()),
        dac,
        registry,
        runner,
    };
    node.db.add_collection(&acting(OWNER), SDL).await.unwrap();
    node.query(
        &acting(OWNER),
        r#"mutation { add_Note(input: {body: "kept"}) { _docID } }"#,
    )
    .await
    .unwrap();
    if matches!(state, Nac::On | Nac::Disabled) {
        node.nac().enable(&did(OWNER)).await.unwrap();
    }
    if state == Nac::Disabled {
        node.disable().await;
    }
    node
}

impl Node {
    fn nac(&self) -> &Arc<NacManager> {
        self.nac.as_ref().unwrap()
    }

    async fn disable(&self) {
        let owner = NacCaller {
            identity: Some(did(OWNER)),
            ..Default::default()
        };
        self.nac().disable_as(&owner).await.unwrap();
    }

    /// The request as an edge runs it: prepared off the database's workers,
    /// then executed.
    async fn query(&self, context: &RequestContext, text: &str) -> Result<String, String> {
        let request = QueryRequest::new(text).with_context(context.clone());
        let prepared = self
            .runner
            .prepare_request(&request)
            .await
            .map_err(|error| error.to_string())?;
        self.answer(self.runner.execute_prepared(request, prepared).await)
    }

    /// The preparation alone, which may ask remote services for inputs.
    async fn prepare(&self, context: &RequestContext, text: &str) -> Result<(), String> {
        let request = QueryRequest::new(text).with_context(context.clone());
        self.runner
            .prepare_request(&request)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// The execution alone, with nothing prepared.
    async fn execute(&self, context: &RequestContext, text: &str) -> Result<String, String> {
        let request = QueryRequest::new(text).with_context(context.clone());
        self.answer(self.runner.execute_prepared(request, None).await)
    }

    fn answer(&self, response: query::QueryResponse) -> Result<String, String> {
        match response.errors.first() {
            Some(error) => Err(error.message.clone()),
            None => Ok(response
                .data
                .map(|data| data.to_string())
                .unwrap_or_default()),
        }
    }

    async fn in_txn(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        text: &str,
    ) -> Result<String, String> {
        let id: TxnId = handle.as_str().parse().unwrap();
        let request = QueryRequest::new(text).with_context(context.clone().with_txn(Some(id)));
        self.answer(self.runner.execute_in_txn(request, handle).await)
    }

    /// Commits `handle` one of the [`COMMITS`] ways, for the node's own
    /// identity in a request that requires node access control.
    async fn commit(&self, way: &str, handle: &TransactionHandle) -> query::Result<()> {
        let (context, registry) = (&requiring(&self.node_did), &self.registry);
        match way {
            "commit" => registry.commit_as(context, handle).await,
            "detached" => registry.commit_detached_as(context, handle).await,
            "unless told" => registry
                .commit_unless_told_as(context, handle)
                .await
                .map(drop),
            _ => registry.commit_confirmed_as(context, handle, vec![]).await,
        }
    }

    async fn bodies(&self) -> String {
        self.query(&acting(OWNER), "query { Note { body } }")
            .await
            .unwrap()
    }
}

fn refused<T, E>(state: Nac, operation: &str, result: Result<T, E>)
where
    E: std::fmt::Display,
{
    match result {
        Ok(_) => panic!("{operation} was served while node access control was {state:?}"),
        Err(error) => assert_eq!(
            error.to_string(),
            P2P_MANAGEMENT_REFUSED,
            "{operation} while node access control was {state:?}"
        ),
    }
}

/// The owner, the node's own identity, a stranger and nobody are all told the
/// same, by every kind of decision made outside a caller's transaction.
#[test]
fn every_decision_outside_a_transaction_refuses_while_it_is_off() {
    workers::block_on(async {
        for state in [Nac::Missing, Nac::NotSetUp, Nac::Disabled] {
            let node = node(state, false).await;
            let db = &node.db;
            let anonymous = RequestContext::default().with_node_acp_required();
            for context in [
                requiring(OWNER),
                requiring(&node.node_did),
                requiring(STRANGER),
                anonymous,
            ] {
                let context = &context;
                let get = NodePermission::CollectionGet;
                refused(state, "no permission", db.require_node_acp(context).await);
                refused(
                    state,
                    "a node check",
                    db.check_node_access_as(context, get).await,
                );
                refused(
                    state,
                    "a collection check",
                    db.check_collection_access_as(context, "bafy", get).await,
                );
                refused(
                    state,
                    "an any-of check",
                    db.check_any_node_access_as(context, &[get]).await,
                );
                refused(state, "status", db.nac_status_as(context).await);
                refused(state, "disable", db.disable_nac_as(context).await);
                refused(state, "re-enable", db.re_enable_nac_as(context).await);
                refused(
                    state,
                    "a node grant",
                    db.add_nac_actor_relationship_as(context, "admin", STRANGER)
                        .await,
                );
                refused(
                    state,
                    "a node revocation",
                    db.delete_nac_actor_relationship_as(context, "admin", STRANGER)
                        .await,
                );
                refused(
                    state,
                    "a collection grant",
                    db.add_nac_collection_relationship_as(context, "Note", "reader", STRANGER)
                        .await,
                );
                refused(
                    state,
                    "an explanation",
                    db.explain_nac_subject_as(context, STRANGER).await,
                );
                refused(
                    state,
                    "listing collections",
                    db.get_collections_as(context, &CollectionSelector::default())
                        .await,
                );
                refused(
                    state,
                    "adding a collection",
                    db.add_collection(context, "type Other { a: Int }").await,
                );
                refused(
                    state,
                    "deleting a collection",
                    db.delete_collection_as(context, "Note").await,
                );
                refused(
                    state,
                    "deleting collections",
                    db.delete_collections_as(context, vec!["Note".into()], true)
                        .await,
                );
                refused(
                    state,
                    "truncating",
                    db.truncate_collection_as(context, "Note", None).await,
                );
                let lens = || lens::LensConfig::new("a", "b", lens::LensModule::default());
                refused(
                    state,
                    "adding a lens",
                    db.add_lens_as(context, lens()).await,
                );
                refused(
                    state,
                    "setting a migration",
                    db.set_migration_as(context, lens()).await,
                );
                refused(
                    state,
                    "patching",
                    db.patch_collection(context, "[]", None).await,
                );
                refused(
                    state,
                    "activating a version",
                    db.set_active_collection_version_as(context, "bafy").await,
                );
                refused(
                    state,
                    "adding a policy",
                    db.add_dac_policy_as(context, "name: p").await,
                );
                refused(
                    state,
                    "adding an encrypted index",
                    db.add_encrypted_index_as(context, "Note", "body").await,
                );
                refused(
                    state,
                    "collecting downsample histories",
                    db.gc_downsample_histories_as(context, None).await,
                );
                refused(
                    state,
                    "a subscription",
                    node.runner
                        .check_subscription_access_as(context, "query { __typename }", None, None)
                        .await,
                );
                refused(state, "listing actions", db.list_actions_as(context).await);
                refused(
                    state,
                    "a backup",
                    db::backup::may(
                        context,
                        db,
                        NodePermission::BackupExport,
                        db::DevelopmentOperation::BackupExport,
                    )
                    .await,
                );
                refused(
                    state,
                    "a block's signer",
                    db::block::verify::verified_block_signer_did_as(
                        context,
                        db,
                        node.dac.as_ref(),
                        "bafy",
                        &acp::Identity::Anonymous,
                    )
                    .await,
                );
                refused(
                    state,
                    "a document's relationships",
                    node.relationships
                        .list_as(context, OWNER, "Note", "doc")
                        .await,
                );
                refused(
                    state,
                    "beginning a transaction",
                    node.registry.begin_as(context, false).await,
                );
                for text in [
                    "query { Note { body } }",
                    "query { __type(name: \"Note\") { name } }",
                    "query { Unknown { body } }",
                    "not graphql",
                    r#"mutation { add_Note(input: {body: "refused"}) { _docID } }"#,
                    r#"mutation { delete_Note(filter: {}) { _docID } }"#,
                    r#"mutation { truncate_Note }"#,
                ] {
                    refused(state, text, node.prepare(context, text).await);
                    refused(state, text, node.execute(context, text).await);
                }
            }
            assert_eq!(node.bodies().await, r#"{"Note":[{"body":"kept"}]}"#);
        }
    })
    .unwrap()
}

/// Every statement of a transaction, and every call about it, is refused while
/// it is off; the transaction itself stays usable by a request that does not
/// require it.
#[test]
fn every_decision_in_a_transaction_refuses_while_it_is_off() {
    workers::block_on(async {
        for state in [Nac::Missing, Nac::NotSetUp, Nac::Disabled] {
            let node = node(state, false).await;
            let registry = &node.registry;
            let handle = registry.begin_as(&acting(OWNER), false).await.unwrap();
            let id: TxnId = handle.as_str().parse().unwrap();
            let context = &requiring(OWNER).with_txn(Some(id));
            let get = NodePermission::CollectionGet;

            refused(
                state,
                "a node check",
                registry.check_node_access_as(context, get).await,
            );
            refused(
                state,
                "a collection check",
                registry
                    .check_collection_access_as(context, "bafy", get)
                    .await,
            );
            refused(
                state,
                "listing collections",
                registry
                    .get_collections_as(context, &CollectionSelector::default())
                    .await,
            );
            refused(
                state,
                "documents, which check no permission of their own",
                registry
                    .get_all_docs_as(context, handle.as_str(), "Note")
                    .await,
            );
            refused(
                state,
                "adding a collection",
                registry
                    .add_collection_as(context, "type Other { a: Int }", Default::default())
                    .await,
            );
            refused(
                state,
                "a collection grant",
                registry
                    .add_nac_collection_relationship_as(context, "Note", "reader", STRANGER)
                    .await,
            );
            for text in [
                "query { Note { body } }",
                "query { __type(name: \"Note\") { name } }",
                r#"mutation { add_Note(input: {body: "refused"}) { _docID } }"#,
            ] {
                refused(state, text, node.in_txn(context, &handle, text).await);
            }
            refused(
                state,
                "outcome",
                registry.outcome_as(context, &handle).await,
            );
            refused(state, "commit", registry.commit_as(context, &handle).await);
            refused(
                state,
                "detached commit",
                registry.commit_detached_as(context, &handle).await,
            );
            refused(
                state,
                "discard",
                registry.discard_as(context, &handle).await,
            );

            node.in_txn(
                &acting(OWNER),
                &handle,
                r#"mutation { add_Note(input: {body: "unmarked"}) { _docID } }"#,
            )
            .await
            .unwrap();
            registry.commit_as(&acting(OWNER), &handle).await.unwrap();
            assert!(node.bodies().await.contains("unmarked"));
            assert!(!node.bodies().await.contains("refused"));
        }
    })
    .unwrap()
}

/// Node access control turned off after a write was checked and before it
/// commits: the commit itself fails, so nothing written under a check that no
/// longer holds is ever kept. The commit is asked for by a request that does
/// not require node access control, so only the transaction's own read of the
/// status can stop it.
#[test]
fn turning_it_off_between_the_check_and_the_commit_aborts_the_write() {
    workers::block_on(async {
        for disabled in [false, true] {
            let node = node(Nac::On, false).await;
            let context = &requiring(&node.node_did);
            let handle = node.registry.begin_as(context, false).await.unwrap();
            node.in_txn(
                context,
                &handle,
                r#"mutation { add_Note(input: {body: "late"}) { _docID } }"#,
            )
            .await
            .unwrap();
            if disabled {
                node.disable().await;
                refused(
                    Nac::Disabled,
                    "commit",
                    node.registry.commit_as(context, &handle).await,
                );
            }
            let committed = node
                .registry
                .commit_as(&acting(&node.node_did), &handle)
                .await;
            assert_eq!(committed.is_ok(), !disabled, "{committed:?}");
            if let Err(error) = committed {
                assert!(error.to_string().contains("conflict"), "{error}");
            }
            assert_eq!(node.bodies().await.contains("late"), !disabled);
        }
    })
    .unwrap()
}

/// A transaction opened while it was off keeps seeing it off once it is back
/// on. Introspection checks no collection, so only the statement's own look in
/// the transaction refuses it.
#[test]
fn a_statement_refuses_what_only_its_open_transaction_sees_is_off() {
    workers::block_on(async {
        let node = node(Nac::Disabled, false).await;
        let handle = node.registry.begin_as(&acting(OWNER), false).await.unwrap();
        node.in_txn(&acting(OWNER), &handle, "query { Note { body } }")
            .await
            .unwrap();
        node.db.re_enable_nac_as(&acting(OWNER)).await.unwrap();

        let schema = "query { __type(name: \"Note\") { name } }";
        refused(
            Nac::Disabled,
            schema,
            node.in_txn(&requiring(OWNER), &handle, schema).await,
        );
        node.query(&requiring(OWNER), schema).await.unwrap();
    })
    .unwrap()
}

/// Turns node access control off once a commit is on its way to the
/// transaction's owner.
struct DisableAtCommit {
    nac: regolith::sync::OnceCell<Arc<NacManager>>,
}

impl db::CommitGate for DisableAtCommit {
    fn enter<'gate>(&'gate self) -> db::CommitWait<'gate> {
        Box::pin(async {
            let Some(nac) = self.nac.get() else { return };
            nac.disable_as(&NacCaller {
                identity: Some(did(OWNER)),
                ..Default::default()
            })
            .await
            .unwrap();
        })
    }

    fn ended(&self) {}
}

/// A write by the node's own identity reads no status, so only the commit's
/// own look, in the transaction, tells that node access control went off after
/// the first one.
#[test]
fn a_marked_commit_is_refused_once_it_went_off_behind_it() {
    workers::block_on(async {
        for way in COMMITS {
            let gate = Arc::new(DisableAtCommit {
                nac: regolith::sync::OnceCell::new(),
            });
            let node = node_with(Nac::On, false, Some(gate.clone())).await;
            let handle = node
                .registry
                .begin_as(&acting(&node.node_did), false)
                .await
                .unwrap();
            node.in_txn(
                &acting(&node.node_did),
                &handle,
                r#"mutation { add_Note(input: {body: "late"}) { _docID } }"#,
            )
            .await
            .unwrap();
            assert!(gate.nac.set(node.nac().clone()).is_ok());
            let error = node.commit(way, &handle).await.expect_err(way);
            // The commit read the status, and the switch-off changed it.
            assert!(
                matches!(
                    &error,
                    query::QueryError::Transaction(query::TransactionError::Conflict(_))
                ),
                "{way}: {error:?}"
            );
            assert_eq!(
                error.commit_outcome(),
                Some(defra_core::CommitOutcome::NotCommitted),
                "{way}: {error}"
            );
            assert!(!node.bodies().await.contains("late"), "{way}");
        }
    })
    .unwrap()
}

/// A transaction opened while node access control was off still sees it off once
/// it is on again. Its commit is refused in the words of every other refusal,
/// and says that nothing was committed.
#[test]
fn a_marked_commit_is_refused_while_its_transaction_sees_it_off() {
    workers::block_on(async {
        for way in COMMITS {
            let node = node(Nac::Disabled, false).await;
            let handle = node
                .registry
                .begin_as(&acting(&node.node_did), false)
                .await
                .unwrap();
            node.in_txn(
                &acting(&node.node_did),
                &handle,
                r#"mutation { add_Note(input: {body: "late"}) { _docID } }"#,
            )
            .await
            .unwrap();
            node.nac()
                .re_enable_as(&NacCaller {
                    identity: Some(did(OWNER)),
                    ..Default::default()
                })
                .await
                .unwrap();
            let error = node.commit(way, &handle).await.expect_err(way);
            assert!(
                matches!(
                    &error,
                    query::QueryError::Transaction(query::TransactionError::CommitRefused(message))
                        if message == P2P_MANAGEMENT_REFUSED
                ),
                "{way}: {error:?}"
            );
            assert_eq!(
                error.commit_outcome(),
                Some(defra_core::CommitOutcome::NotCommitted),
                "{way}"
            );
            assert!(!node.bodies().await.contains("late"), "{way}");
        }
    })
    .unwrap()
}

/// The refusal comes before anything is said about the request itself, such as
/// that its identity is malformed.
#[test]
fn a_malformed_identity_is_not_told_apart_while_it_is_off() {
    workers::block_on(async {
        let node = node(Nac::Disabled, false).await;
        let handle = node.registry.begin_as(&acting(OWNER), false).await.unwrap();
        let added = node
            .registry
            .add_collection(
                &requiring("not a DID"),
                handle.as_str(),
                "type Other { a: Int }",
                schema::IfExists::Refuse,
            )
            .await;
        refused(Nac::Disabled, "adding a collection", added);
    })
    .unwrap()
}

/// Explaining a subject's permissions looks at the status in its own snapshot,
/// whatever its caller checked before; a store that has no snapshots is asked
/// directly.
#[test]
fn explaining_a_subject_refuses_what_its_own_snapshot_sees_is_off() {
    workers::block_on(async {
        let separate = Arc::new(NacManager::new(
            Arc::new(zanzibar::MemoryZanzibarStore::new()),
            NacConfig::new(),
        ));
        separate.initialize(None).await.unwrap();
        separate.enable(&did(OWNER)).await.unwrap();
        let node = node(Nac::On, false).await;
        for manager in [node.nac(), &separate] {
            let caller = NacCaller {
                identity: Some(did(OWNER)),
                refused_while_off: Some(db::DevelopmentOperation::P2pManagement),
                ..Default::default()
            };
            let (owner, stranger) = (did(OWNER), did(STRANGER));
            let explained = || manager.explain_subject(&caller, &owner, &stranger);
            explained().await.unwrap();
            manager
                .disable_as(&NacCaller {
                    identity: Some(did(OWNER)),
                    ..Default::default()
                })
                .await
                .unwrap();
            refused(Nac::Disabled, "explaining a subject", explained().await);
        }
    })
    .unwrap()
}

/// A request that requires node access control learns nothing of a transaction
/// while it is off, not even that there is none.
#[test]
fn a_missing_transaction_is_not_told_apart_while_it_is_off() {
    workers::block_on(async {
        let node = node(Nac::Disabled, false).await;
        let missing = TransactionHandle::new("999999".to_owned());
        refused(
            Nac::Disabled,
            "query",
            node.in_txn(&requiring(OWNER), &missing, "query { Note { body } }")
                .await,
        );
        assert!(node
            .db
            .check_any_node_access_as(&requiring(OWNER), &[])
            .await
            .is_err());
    })
    .unwrap()
}

/// Every autocommit write and read decides on the status its own transaction
/// reads. Another manager over the same store turns node access control off, so
/// the checks made before the transaction still see it on in this one's memory,
/// and only the transaction can tell.
#[test]
fn an_attempt_refuses_what_only_its_transaction_sees_is_off() {
    workers::block_on(async {
        let node = node(Nac::On, false).await;
        let elsewhere = NacManager::new_bound(node.zanzibar.clone(), NacConfig::new());
        elsewhere.initialize(None).await.unwrap();
        elsewhere
            .disable_as(&NacCaller {
                identity: Some(did(OWNER)),
                ..Default::default()
            })
            .await
            .unwrap();
        let context = &requiring(OWNER);
        node.db
            .require_node_acp(context)
            .await
            .expect("the manager's own memory still says on");

        let state = Nac::Disabled;
        for text in [
            "query { Note { body } }",
            r#"mutation { add_Note(input: {body: "refused"}) { _docID } }"#,
            r#"mutation { update_Note(filter: {}, input: {body: "refused"}) { _docID } }"#,
            r#"mutation { delete_Note(filter: {}) { _docID } }"#,
            r#"mutation @explain(type: execute) { add_Note(input: {body: "refused"}) { _docID } }"#,
        ] {
            refused(state, text, node.query(context, text).await);
        }
        refused(
            state,
            "listing actions",
            node.db.list_actions_as(context).await,
        );
        refused(
            state,
            "listing index actions",
            node.db.list_index_actions_as(context, "").await,
        );
        refused(
            state,
            "adding a lens",
            node.db
                .add_lens_as(
                    context,
                    lens::LensConfig {
                        lenses: Vec::new(),
                        ..lens::LensConfig::new("", "", lens::LensModule::default())
                    },
                )
                .await,
        );
        refused(
            state,
            "adding a collection",
            node.db
                .add_collection(context, "type Other { a: Int }")
                .await,
        );
        for text in [
            "query { Note { body } }",
            "mutation { delete_Note(filter: {}) { _docID } }",
        ] {
            let request = QueryRequest::new(text).with_context(context.clone());
            let response = node.runner.execute(request).await;
            assert!(response.errors[0].is_access_refused(), "{text}");
        }
        let atomic: query::executor::AtomicOperation = Arc::new(|executor| {
            Box::pin(async move {
                executor
                    .execute(QueryRequest::new(
                        r#"mutation { add_Note(input: {body: "refused"}) { _docID } }"#,
                    ))
                    .await;
                Ok(serde_json::Value::Null)
            })
        });
        refused(
            state,
            "an atomic operation",
            node.runner.execute_atomic(context.clone(), atomic).await,
        );
        refused(
            state,
            "deleting a collection",
            node.db.delete_collection_as(context, "Note").await,
        );
        refused(state, "disable", node.db.disable_nac_as(context).await);
        refused(
            state,
            "a document relationship",
            node.relationships
                .add_as(
                    context,
                    OWNER,
                    db::DocRelationship {
                        collection: "Note",
                        doc_id: "doc",
                        relation: "reader",
                        target: STRANGER,
                    },
                )
                .await,
        );
        refused(
            state,
            "a block's signer",
            db::block::verify::verified_block_signer_did_as(
                context,
                &node.db,
                node.dac.as_ref(),
                "bafy",
                &acp::Identity::Anonymous,
            )
            .await,
        );
        assert_eq!(node.bodies().await, r#"{"Note":[{"body":"kept"}]}"#);
    })
    .unwrap()
}

/// A manager with a store of its own is asked there, not in the database's
/// store, whatever an earlier manager left in it.
#[test]
fn a_manager_with_its_own_store_decides_from_it() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let earlier = NacManager::new_bound(
            Arc::new(PersistentZanzibarStore::from_store(store.clone())),
            NacConfig::new(),
        );
        earlier.initialize(None).await.unwrap();
        earlier.enable(&did(OWNER)).await.unwrap();

        let own =
            PersistentZanzibarStore::from_store(Arc::new(RegolithStore::in_memory().unwrap()));
        let manager = Arc::new(NacManager::new(Arc::new(own), NacConfig::new()));
        manager.initialize(None).await.unwrap();
        let database = Arc::new(DB::from_arc(store).unwrap());
        database.set_nac_manager(manager.clone());
        let registry = DbTransactionRegistry::new(database.clone());
        let handle = registry.begin_as(&acting(OWNER), false).await.unwrap();
        let context = &requiring(OWNER);
        let listed = || {
            registry.check_node_access_in_txn_as(
                context,
                handle.as_str(),
                NodePermission::CollectionGet,
            )
        };
        refused(Nac::NotSetUp, "a node check", listed().await);
        manager.enable(&did(OWNER)).await.unwrap();
        listed().await.unwrap();

        // Any request: a stranger is refused by the grants of the manager in
        // use, and served once they allow it, whatever the earlier one says.
        let stranger = &acting(STRANGER);
        assert!(database.list_actions_as(stranger).await.is_err());
        let export = || {
            db::backup::may(
                stranger,
                &database,
                NodePermission::BackupExport,
                db::DevelopmentOperation::BackupExport,
            )
        };
        assert!(export().await.is_err());
        for permission in [NodePermission::ActionList, NodePermission::BackupExport] {
            manager
                .add_permission_grant(&did(OWNER), &did(STRANGER), permission)
                .await
                .unwrap();
        }
        database.list_actions_as(stranger).await.unwrap();
        export().await.unwrap();
    })
    .unwrap()
}

/// While it is on, requiring it changes nothing: grants decide.
#[test]
fn it_is_decided_as_any_other_request_while_on() {
    workers::block_on(async {
        let node = node(Nac::On, false).await;
        for (did, held) in [
            (OWNER, true),
            (node.node_did.as_str(), true),
            (STRANGER, false),
        ] {
            let context = &requiring(did);
            let get = NodePermission::CollectionGet;
            let checks = [
                node.db.check_node_access_as(context, get).await,
                node.db
                    .check_collection_access_as(context, "bafy", get)
                    .await,
            ];
            for check in checks {
                assert_eq!(check.is_ok(), held, "{did}: {check:?}");
                if let Err(error) = check {
                    assert!(matches!(error, db::Error::NotAuthorized { .. }), "{error}");
                }
            }
            assert_eq!(
                node.db
                    .check_any_node_access_as(context, &[NodePermission::DocumentUpdate, get])
                    .await
                    .unwrap(),
                held
            );
            node.db.require_node_acp(context).await.unwrap();
            let read = node.query(context, "query { Note { body } }").await;
            match held {
                true => assert_eq!(read.unwrap(), r#"{"Note":[{"body":"kept"}]}"#),
                false => assert!(read
                    .unwrap_err()
                    .starts_with("not authorized to perform operation. Permission: ")),
            }
        }
    })
    .unwrap()
}

/// A node in development mode serves such a request with node access control
/// off, as it serves everyone.
#[test]
fn development_mode_serves_it_while_off() {
    workers::block_on(async {
        for state in [Nac::Missing, Nac::NotSetUp, Nac::Disabled] {
            let node = node(state, true).await;
            let context = &requiring(STRANGER);
            node.db.require_node_acp(context).await.unwrap();
            let handle = node.registry.begin_as(context, false).await.unwrap();
            node.in_txn(
                context,
                &handle,
                r#"mutation { add_Note(input: {body: "served"}) { _docID } }"#,
            )
            .await
            .unwrap();
            node.registry.commit_as(context, &handle).await.unwrap();
            assert!(node.bodies().await.contains("served"));
        }
    })
    .unwrap()
}
