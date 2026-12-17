//! Collection-level NAC relationship grants and revocations (`reader` only).
//!
//! Requirements: `defra.acp.nac_collection_scope.grants`,
//! `defra.acp.nac_collection_scope.revoke` and
//! `defra.acp.nac_collection_scope.unreadable`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use acp::nac::NodePermission;
use acp::{PersistentZanzibarStore, Subject, ZanzibarStore};
use async_trait::async_trait;
use db::nac::NacConfig;
use db::{NacManager, DB};
use defra_core::RequestContext;
use identity::Did;
use regolith::sync::OnceCell;
use storage::corekv::{
    private::Sealed, Key, Result as KvResult, RetryAttempt, RetryAttemptError, RetryAttemptValue,
    RetryOptions, Store, Txn,
};
use storage::keys::systemstore::{CollectionKey, CollectionVersionKey};
use storage::RegolithStore;

use crate::collection_owner::{did, ALICE, BOB, OWNER};

const NODE_POLICY_ID: &str = "defra-nac-policy";
const CAROL: &str = "did:key:z6Mkm9gM7D2F5cJ8rP3tV6wX1yZ4aB7cE2fH9kL3nQ5sU8vW";

fn acting(value: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(value.to_owned()))
}

fn anon() -> RequestContext {
    RequestContext::default()
}

fn sdl(name: &str) -> String {
    format!("type {name} {{ value: String }}")
}

struct Node {
    db: Arc<DB>,
    nac: Arc<NacManager<PersistentZanzibarStore>>,
}

async fn node(config: NacConfig) -> Node {
    node_over(config, None).await
}

async fn node_with_identity(config: NacConfig, node_identity: identity::RawIdentity) -> Node {
    node_over(config, Some(node_identity)).await
}

async fn node_over(config: NacConfig, node_identity: Option<identity::RawIdentity>) -> Node {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let options = match node_identity {
        Some(identity) => db::DbOptions::default().with_node_identity(identity),
        None => db::DbOptions::default(),
    };
    let db = Arc::new(DB::from_arc_with_options(store.clone(), options).unwrap());
    let nac_store = Arc::new(PersistentZanzibarStore::from_store(store));
    let nac = Arc::new(NacManager::new_bound(nac_store, config));
    nac.initialize(Some(&did(OWNER))).await.unwrap();
    db.set_nac_manager(nac.clone());
    Node { db, nac }
}

impl Node {
    async fn grant(&self, relation: NodePermission, target: &Did) {
        self.nac
            .add_permission_grant(&did(OWNER), target, relation)
            .await
            .unwrap();
    }

    async fn add_admin(&self, target: &Did) {
        self.nac.add_admin(&did(OWNER), target).await.unwrap();
    }

    /// Read collection `reader` tuples directly from the ACP store.
    async fn readers(&self, object_id: &str) -> Vec<Did> {
        let txn = self.db.new_txn(true).await.unwrap();
        let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        let subjects = store
            .get_relation_subjects(NODE_POLICY_ID, "collection", object_id, "reader")
            .await
            .unwrap();
        drop(store);
        drop(txn);
        let mut dids: Vec<Did> = subjects
            .into_iter()
            .filter_map(|subject| match subject {
                Subject::Entity(did) => Some(did),
                _ => None,
            })
            .collect();
        dids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        dids
    }
}

/// `.grants`: a collection's owner, a node admin, and the node's own identity
/// may grant and revoke `reader` on a collection (keyed by its stable
/// collection ID across patches), without withdrawing the node edge snapshot.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.grants")]
fn owner_and_admin_grant_and_revoke_reader_on_collection() {
    workers::block_on(async {
        let raw_node_id =
            identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
        let node = node_with_identity(NacConfig::new().with_enabled(), raw_node_id).await;
        let node_id = node.db.node_did().expect("node identity configured");

        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        node.grant(NodePermission::CollectionPatch, &did(ALICE))
            .await;

        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("Notes"))
            .await
            .unwrap();
        let collection_id = created[0].collection_id.clone();

        let edge_before = node.nac.edge_generation();

        // Owner grants `reader` to BOB -> newly created (`existed_already = false`).
        let existed = node
            .db
            .add_nac_collection_relationship_as(&acting(ALICE), "Notes", "reader", BOB)
            .await
            .unwrap();
        assert!(!existed, "first grant should report existed_already = false");
        assert_eq!(node.readers(&collection_id).await, vec![did(BOB)]);
        assert_eq!(
            node.nac.edge_generation(),
            edge_before,
            "collection tuples do not withdraw the node edge snapshot"
        );

        // Repeat grant is idempotent (`existed_already = true`).
        let existed_again = node
            .db
            .add_nac_collection_relationship_as(&acting(ALICE), "Notes", "reader", BOB)
            .await
            .unwrap();
        assert!(
            existed_again,
            "repeat grant should report existed_already = true"
        );

        // Patching the collection preserves its stable collection_id and its `reader` grant.
        let patch = format!(
            r#"[{{"op": "add", "path": "/{vid}/Fields/-", "value": {{"Name": "extra", "Kind": 11}}}}]"#,
            vid = created[0].version_id
        );
        node.db
            .patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
        assert_eq!(node.readers(&collection_id).await, vec![did(BOB)]);

        // Node's own identity (even when distinct from NAC owner) can grant and
        // revoke on any collection, including an ownerless one it created.
        let ownerless = node
            .db
            .add_collection(&acting(node_id.as_str()), &sdl("SystemLog"))
            .await
            .unwrap();
        let ownerless_id = ownerless[0].collection_id.clone();
        assert!(
            !node
                .db
                .add_nac_collection_relationship_as(
                    &acting(node_id.as_str()),
                    "SystemLog",
                    "reader",
                    BOB,
                )
                .await
                .unwrap()
        );
        assert_eq!(node.readers(&ownerless_id).await, vec![did(BOB)]);
        assert!(node
            .db
            .delete_nac_collection_relationship_as(
                &acting(node_id.as_str()),
                "SystemLog",
                "reader",
                BOB,
            )
            .await
            .unwrap());
        assert!(node.readers(&ownerless_id).await.is_empty());

        // Node admin grants and revokes on Alice's collection too.
        node.add_admin(&did(CAROL)).await;
        assert!(
            !node
                .db
                .add_nac_collection_relationship_as(&acting(CAROL), "Notes", "reader", CAROL)
                .await
                .unwrap()
        );
        assert_eq!(
            node.readers(&collection_id).await,
            vec![did(BOB), did(CAROL)]
        );

        // Owner revokes BOB (survives patch resolution by name) and CAROL.
        assert!(node
            .db
            .delete_nac_collection_relationship_as(&acting(ALICE), "Notes", "reader", BOB)
            .await
            .unwrap());
        assert!(
            !node
                .db
                .delete_nac_collection_relationship_as(&acting(ALICE), "Notes", "reader", BOB)
                .await
                .unwrap(),
            "second revoke reports record_found = false"
        );
        assert!(node
            .db
            .delete_nac_collection_relationship_as(&acting(CAROL), "Notes", "reader", CAROL)
            .await
            .unwrap());
        assert!(node.readers(&collection_id).await.is_empty());
        assert_eq!(
            node.nac.edge_generation(),
            edge_before + 1,
            "the earlier add_admin bumped the edge snapshot once; none of the collection grants or revokes did"
        );
    })
    .unwrap()
}

/// `.grants`: every refusal fires in `NacManager::decide_relationship`'s exact
/// order, and an unauthorized caller learns nothing about whether a collection
/// exists.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.grants")]
fn refusal_order_matches_spec_and_leaks_nothing() {
    workers::block_on(async {
        // 1. NAC not configured (no manager at all, and an uninitialized manager).
        let unconfigured_store = Arc::new(RegolithStore::in_memory().unwrap());
        let unconfigured_db = Arc::new(DB::from_arc(unconfigured_store.clone()).unwrap());
        assert_eq!(
            unconfigured_db
                .add_nac_collection_relationship_as(&acting(OWNER), "Notes", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "node acp is not configured"
        );
        let uninit_nac = Arc::new(NacManager::new_bound(
            Arc::new(PersistentZanzibarStore::from_store(unconfigured_store)),
            NacConfig::default(),
        ));
        unconfigured_db.set_nac_manager(uninit_nac);
        assert_eq!(
            unconfigured_db
                .delete_nac_collection_relationship_as(&acting(OWNER), "Notes", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "node acp is not configured"
        );

        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        node.db
            .add_collection(&acting(ALICE), &sdl("Secret"))
            .await
            .unwrap();

        // 2. Unauthorized caller: stranger, reader, node-wide `add-nac-relation`
        //    / `delete-nac-relation` holder (non-admin), and anonymous caller.
        //    All hear `not authorized`, even for missing/empty collection or
        //    invalid relation/target — leaking nothing about existence.
        node.db
            .add_nac_collection_relationship_as(&acting(ALICE), "Secret", "reader", BOB)
            .await
            .unwrap();
        node.grant(NodePermission::NacRelationAdd, &did(CAROL))
            .await;
        node.grant(NodePermission::NacRelationDelete, &did(CAROL))
            .await;

        for (caller_ctx, label) in [
            (acting(BOB), "collection reader"),
            (acting(CAROL), "non-admin add/delete-nac-relation holder"),
            (anon(), "anonymous"),
        ] {
            for (collection, relation, target) in [
                ("Secret", "reader", CAROL),
                ("DoesNotExist", "reader", CAROL),
                ("", "owner", ""),
            ] {
                assert_eq!(
                    node.db
                        .add_nac_collection_relationship_as(
                            &caller_ctx,
                            collection,
                            relation,
                            target
                        )
                        .await
                        .unwrap_err()
                        .to_string(),
                    "not authorized to perform operation. Permission: add-nac-relation",
                    "{label} add on ({collection:?}, {relation:?}, {target:?})"
                );
                assert_eq!(
                    node.db
                        .delete_nac_collection_relationship_as(
                            &caller_ctx,
                            collection,
                            relation,
                            target,
                        )
                        .await
                        .unwrap_err()
                        .to_string(),
                    "not authorized to perform operation. Permission: delete-nac-relation",
                    "{label} delete on ({collection:?}, {relation:?}, {target:?})"
                );
            }
        }

        // 5. Empty target comes before relation and collection checks.
        for caller in [ALICE, OWNER] {
            assert_eq!(
                node.db
                    .add_nac_collection_relationship_as(&acting(caller), "Secret", "owner", "")
                    .await
                    .unwrap_err()
                    .to_string(),
                "acp relationship target actor must not be empty"
            );
            assert_eq!(
                node.db
                    .delete_nac_collection_relationship_as(&acting(caller), "Secret", "owner", "")
                    .await
                    .unwrap_err()
                    .to_string(),
                "acp relationship target actor must not be empty"
            );
        }

        // 6. Relation must be `reader` only (`owner`, `writer`, `manager`,
        //    `admin`, empty all refused before target DID validation).
        for bad_rel in ["owner", "writer", "manager", "admin", ""] {
            assert_eq!(
                node.db
                    .add_nac_collection_relationship_as(&acting(ALICE), "Secret", bad_rel, "*")
                    .await
                    .unwrap_err()
                    .to_string(),
                "relation not in resource",
                "add bad relation {bad_rel:?}"
            );
            assert_eq!(
                node.db
                    .delete_nac_collection_relationship_as(&acting(ALICE), "Secret", bad_rel, "*")
                    .await
                    .unwrap_err()
                    .to_string(),
                "relation not in resource",
                "delete bad relation {bad_rel:?}"
            );
        }

        // 7. Target must be a valid concrete DID on BOTH add AND delete,
        //    checked before collection checks: no `*`, no non-DID, and no
        //    `did:key:` whose key portion is empty or only whitespace, which
        //    `Did::new` would otherwise accept as a prefix with a non-empty
        //    suffix.
        for bad_target in ["*", "not-a-did", "did:key:", "did:key: ", "did:key:\t"] {
            assert_eq!(
                node.db
                    .add_nac_collection_relationship_as(&acting(OWNER), "", "reader", bad_target)
                    .await
                    .unwrap_err()
                    .to_string(),
                "actor must be a valid did",
                "add bad target {bad_target:?}"
            );
            assert_eq!(
                node.db
                    .delete_nac_collection_relationship_as(&acting(OWNER), "", "reader", bad_target)
                    .await
                    .unwrap_err()
                    .to_string(),
                "actor must be a valid did",
                "delete bad target {bad_target:?}"
            );
        }

        // 8. Empty collection name (for an authorized node admin).
        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&acting(OWNER), "", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "collection name can't be empty"
        );
        assert_eq!(
            node.db
                .delete_nac_collection_relationship_as(&acting(OWNER), "", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "collection name can't be empty"
        );

        // 9. Missing collection (for an authorized node admin).
        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&acting(OWNER), "Missing", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "collection 'Missing' not found"
        );
        assert_eq!(
            node.db
                .delete_nac_collection_relationship_as(&acting(OWNER), "Missing", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "collection 'Missing' not found"
        );

        // 4. Anonymous caller when `*` holds node `admin` passes check 2 and
        //    hits check 4 (`node acp relationship operation requires identity`).
        node.add_admin(&Did::wildcard()).await;
        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&anon(), "Secret", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "node acp relationship operation requires identity"
        );
        assert_eq!(
            node.db
                .delete_nac_collection_relationship_as(&anon(), "Secret", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "node acp relationship operation requires identity"
        );

        // 3. NAC temporarily disabled: every caller hears Go's
        //    ACP-not-available message, because while NAC is off the authority
        //    step answers yes for all of them (Go's `checkNodeAccess` returns
        //    nil off, and `addNACActorRelationship` then refuses with
        //    `ErrACPOperationButACPNotAvailable`), so a stranger, a reader, a
        //    non-admin and the node owner all reach this refusal.
        node.db.disable_nac_as(&acting(OWNER)).await.unwrap();
        for caller in [anon(), acting(CAROL), acting(BOB), acting(OWNER)] {
            assert_eq!(
                node.db
                    .add_nac_collection_relationship_as(&caller, "Secret", "reader", BOB)
                    .await
                    .unwrap_err()
                    .to_string(),
                "operation requires ACP, but ACP not available"
            );
            assert_eq!(
                node.db
                    .delete_nac_collection_relationship_as(&caller, "Secret", "reader", BOB)
                    .await
                    .unwrap_err()
                    .to_string(),
                "operation requires ACP, but ACP not available"
            );
        }
    })
    .unwrap()
}

/// `.grants`: an enabled NAC manager not bound to the database store fails
/// with `UnboundTransaction` instead of writing outside the transaction.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.grants")]
fn unbound_nac_manager_refuses_collection_grant() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        let unbound = Arc::new(db::create_memory_nac_manager(
            NacConfig::new().with_enabled(),
        ));
        unbound.initialize(Some(&did(OWNER))).await.unwrap();
        db.set_nac_manager(unbound);

        let error = db
            .add_nac_collection_relationship_as(&acting(OWNER), "Notes", "reader", BOB)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("not bound to the transaction"),
            "expected UnboundTransaction, got: {error}"
        );

        // When NAC is temporarily disabled on an unbound manager, report
        // `operation requires ACP, but ACP not available` rather than
        // `UnboundTransaction`.
        db.disable_nac_as(&acting(OWNER)).await.unwrap();
        assert_eq!(
            db.add_nac_collection_relationship_as(&acting(OWNER), "Notes", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "operation requires ACP, but ACP not available"
        );
    })
    .unwrap()
}

/// What the owner and a node admin hear when `Corrupt`'s stored definition is
/// `{not-json`: the read error with its JSON decode reason.
const CORRUPT_UNREADABLE: &str =
    "failed to deserialize schema for collection 'Corrupt': key must be a string at line 1 column 2";
/// The same for `Notes`.
const NOTES_UNREADABLE: &str =
    "failed to deserialize schema for collection 'Notes': key must be a string at line 1 column 2";

/// `.unreadable`: when the in-transaction collection lookup fails with a decode
/// error, a caller who is not the collection's owner (nor a node admin) is
/// refused in the same words a missing collection gets, so an unreadable
/// collection discloses nothing an absent one does not. The owner, recognised
/// on the collection ID the name and version indexes give without the
/// definition, and a node admin, whose authority is verified without the
/// collection, both see the lookup error at step 9.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.unreadable")]
fn collection_lookup_error_does_not_authorize_or_leak_existence() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("Corrupt"))
            .await
            .unwrap();
        let version_id = created[0].version_id.clone();

        // Corrupt the stored collection definition bytes so `txn.get_collection`
        // returns an `Err` rather than `Ok(None)`.
        let txn = node.db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(&CollectionKey::new(&version_id).bytes(), b"{not-json")
            .await
            .unwrap();
        txn.commit().await.unwrap();

        // Anonymous callers can never own a collection, so they still receive
        // `not authorized`.
        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&anon(), "Corrupt", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "not authorized to perform operation. Permission: add-nac-relation"
        );

        // A caller who does not own the collection is refused exactly as a
        // missing collection refuses it: the failure itself would tell it
        // that the collection exists.
        for collection in ["Corrupt", "Missing"] {
            assert_eq!(
                node.db
                    .add_nac_collection_relationship_as(&acting(BOB), collection, "reader", BOB)
                    .await
                    .unwrap_err()
                    .to_string(),
                "not authorized to perform operation. Permission: add-nac-relation",
                "a {collection} lookup must not tell a non-owner anything"
            );
            assert_eq!(
                node.db
                    .delete_nac_collection_relationship_as(&acting(BOB), collection, "reader", BOB)
                    .await
                    .unwrap_err()
                    .to_string(),
                "not authorized to perform operation. Permission: delete-nac-relation"
            );
        }
        // The owner of a missing collection owns nothing, so it is refused too.
        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&acting(ALICE), "Missing", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "not authorized to perform operation. Permission: add-nac-relation"
        );
        // The owner of the unreadable collection is recognised without its
        // definition and hears why, for a grant and a revoke alike.
        for error in [
            node.db
                .add_nac_collection_relationship_as(&acting(ALICE), "Corrupt", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            node.db
                .delete_nac_collection_relationship_as(&acting(ALICE), "Corrupt", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
        ] {
            assert_eq!(
                error, CORRUPT_UNREADABLE,
                "the owner must see the decode error and its reason, not a refusal"
            );
        }
        // The owner's input is still checked before the collection.
        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&acting(ALICE), "Corrupt", "owner", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "relation not in resource"
        );
        // Nothing was written by any of the refused calls.
        assert!(node.readers(&created[0].collection_id).await.is_empty());

        // A node admin's authority is verified without the collection, so the
        // lookup failure surfaces to it instead of being reported as a refusal.
        // Input validation still runs first.
        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&acting(OWNER), "Corrupt", "owner", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "relation not in resource"
        );
        let error = node
            .db
            .add_nac_collection_relationship_as(&acting(OWNER), "Corrupt", "reader", BOB)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error, CORRUPT_UNREADABLE,
            "an admin must see the decode error and its reason, not a refusal"
        );
    })
    .unwrap()
}

/// `.unreadable`: the version scan an unreadable definition is resolved
/// through reads every collection's versions, so an anonymous caller, who is
/// refused before the scan could help it, must not trigger it. The probe wraps
/// the store and counts the scans opened with the version prefix, the one
/// `DbTxn::collection_id_from_indexes` uses.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.unreadable")]
fn an_anonymous_refusal_does_not_scan_the_version_index() {
    workers::block_on(async {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let scanned = Arc::new(AtomicUsize::new(0));
        let store = Arc::new(VersionScanProbe {
            inner: Arc::clone(&inner),
            scanned: Arc::clone(&scanned),
        });
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let nac_store = Arc::new(PersistentZanzibarStore::from_store(store));
        let nac = Arc::new(NacManager::new_bound(
            nac_store,
            NacConfig::new().with_enabled(),
        ));
        nac.initialize(Some(&did(OWNER))).await.unwrap();
        db.set_nac_manager(nac.clone());
        nac.add_permission_grant(
            &did(OWNER),
            &did(ALICE),
            NodePermission::CollectionCreate,
        )
        .await
        .unwrap();

        let created = db
            .add_collection(&acting(ALICE), &sdl("Corrupt"))
            .await
            .unwrap();
        let version_id = created[0].version_id.clone();
        let txn = db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(&CollectionKey::new(&version_id).bytes(), b"{not-json")
            .await
            .unwrap();
        txn.commit().await.unwrap();

        assert_eq!(
            db.add_nac_collection_relationship_as(&anon(), "Corrupt", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "not authorized to perform operation. Permission: add-nac-relation"
        );
        assert_eq!(
            scanned.load(Ordering::SeqCst),
            0,
            "an anonymous caller is refused before its identity could name an owner, so it must not read the version index"
        );

        // A caller with an identity still pays for it, and is what the owner
        // of the unreadable collection is found on.
        scanned.store(0, Ordering::SeqCst);
        assert_eq!(
            db.add_nac_collection_relationship_as(&acting(BOB), "Corrupt", "reader", BOB)
                .await
                .unwrap_err()
                .to_string(),
            "not authorized to perform operation. Permission: add-nac-relation"
        );
        assert_eq!(
            scanned.load(Ordering::SeqCst),
            1,
            "a named caller that is not the owner still resolves the collection ID to check ownership"
        );
    })
    .unwrap()
}

/// `.unreadable`: a migration placeholder can leave its own version index
/// entry for the version a collection later activates, under
/// `OrphanCollectionID` or under another collection's ID. The orphan entry
/// does not hide the owner. Another collection's claim leaves the version
/// named by no single collection, so neither collection's owner hears more
/// than a missing collection says, while a node admin still hears the error.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.unreadable")]
fn a_migration_placeholder_entry_does_not_misname_the_owner() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        for creator in [ALICE, BOB] {
            node.grant(NodePermission::CollectionCreate, &did(creator))
                .await;
        }
        let notes = node
            .db
            .add_collection(&acting(ALICE), &sdl("Notes"))
            .await
            .unwrap();
        let other = node
            .db
            .add_collection(&acting(BOB), &sdl("Other"))
            .await
            .unwrap();
        let version_id = notes[0].version_id.clone();

        let txn = node.db.new_txn(false).await.unwrap();
        let store = txn.systemstore().unwrap();
        store
            .set(
                &CollectionVersionKey::new(schema::ORPHAN_COLLECTION_ID, &version_id).bytes(),
                b"1",
            )
            .await
            .unwrap();
        store
            .set(&CollectionKey::new(&version_id).bytes(), b"{not-json")
            .await
            .unwrap();
        drop(store);
        txn.commit().await.unwrap();

        let unreadable = NOTES_UNREADABLE;
        let error = node
            .db
            .add_nac_collection_relationship_as(&acting(ALICE), "Notes", "reader", CAROL)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, unreadable, "an orphan entry must not hide the owner");

        let txn = node.db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .set(
                &CollectionVersionKey::new(&other[0].collection_id, &version_id).bytes(),
                b"1",
            )
            .await
            .unwrap();
        txn.commit().await.unwrap();

        for caller in [ALICE, BOB] {
            assert_eq!(
                node.db
                    .add_nac_collection_relationship_as(&acting(caller), "Notes", "reader", CAROL)
                    .await
                    .unwrap_err()
                    .to_string(),
                "not authorized to perform operation. Permission: add-nac-relation",
                "a version two collections claim names neither owner"
            );
        }
        let error = node
            .db
            .add_nac_collection_relationship_as(&acting(OWNER), "Notes", "reader", CAROL)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, unreadable, "a node admin still hears it");
        assert!(node.readers(&notes[0].collection_id).await.is_empty());
    })
    .unwrap()
}

/// `.unreadable`: a version index entry for the active version whose
/// collection ID is not UTF-8 is a damaged claimant nobody can tell apart from
/// the owner's own entry, so the version is named by no collection: the owner
/// hears what a missing collection says, while a node admin still hears the
/// read error.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.unreadable")]
fn a_damaged_version_entry_names_no_owner() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        let notes = node
            .db
            .add_collection(&acting(ALICE), &sdl("Notes"))
            .await
            .unwrap();
        let version_id = notes[0].version_id.clone();
        let mut damaged = CollectionVersionKey::version_prefix();
        damaged.extend_from_slice(&[0xff, b'/']);
        damaged.extend_from_slice(version_id.as_bytes());

        let txn = node.db.new_txn(false).await.unwrap();
        let store = txn.systemstore().unwrap();
        store.set(&damaged, b"1").await.unwrap();
        store
            .set(&CollectionKey::new(&version_id).bytes(), b"{not-json")
            .await
            .unwrap();
        drop(store);
        txn.commit().await.unwrap();

        assert_eq!(
            node.db
                .add_nac_collection_relationship_as(&acting(ALICE), "Notes", "reader", CAROL)
                .await
                .unwrap_err()
                .to_string(),
            "not authorized to perform operation. Permission: add-nac-relation",
            "a damaged claimant of the version names no owner"
        );
        let error = node
            .db
            .add_nac_collection_relationship_as(&acting(OWNER), "Notes", "reader", CAROL)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, NOTES_UNREADABLE, "a node admin still hears it");
        assert!(node.readers(&notes[0].collection_id).await.is_empty());
    })
    .unwrap()
}

/// `.revoke`: granting `reader` gives `get-collection` and `read-document` (and
/// nothing else) on the collection resource; revoking it immediately removes
/// those permissions; and holding both a node-wide grant and `reader` keeps
/// read access after the node-wide grant is revoked until `reader` is revoked.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.revoke")]
fn reader_grant_and_revoke_update_policy_decisions() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("Journal"))
            .await
            .unwrap();
        let col_id = created[0].collection_id.clone();

        let check = |perm: NodePermission| {
            let db = Arc::clone(&node.db);
            let col_id = col_id.clone();
            async move {
                let txn = db.new_txn(true).await.unwrap();
                let store = Arc::new(acp::zanzibar::store::TransactionZanzibarStore::new(
                    txn.acpstore().unwrap(),
                ));
                let mut engine = zanzibar::PermissionEngine::new(store);
                engine.add_policy(&acp::nac::create_node_policy());
                let allowed = engine
                    .check(
                        NODE_POLICY_ID,
                        "collection",
                        &col_id,
                        perm.as_str(),
                        &did(BOB),
                    )
                    .await
                    .unwrap();
                drop(engine);
                drop(txn);
                allowed
            }
        };

        assert!(!check(NodePermission::CollectionGet).await);
        assert!(!check(NodePermission::DocumentRead).await);

        // Grant `reader`: Bob gets reads only.
        assert!(!node
            .db
            .add_nac_collection_relationship_as(&acting(ALICE), "Journal", "reader", BOB)
            .await
            .unwrap());
        assert!(check(NodePermission::CollectionGet).await);
        assert!(check(NodePermission::DocumentRead).await);
        assert!(!check(NodePermission::DocumentUpdate).await);
        assert!(!check(NodePermission::CollectionPatch).await);

        // With both a node-wide grant and `reader`, revoking the node-wide
        // grant leaves Bob's collection read access intact: the delete must
        // report that it found the grant, or the assertion below would pass on
        // Bob's `reader` relation alone.
        node.grant(NodePermission::DocumentRead, &did(BOB)).await;
        assert!(node
            .db
            .delete_nac_actor_relationship_as(&acting(OWNER), "read-document", BOB)
            .await
            .unwrap());
        assert!(check(NodePermission::DocumentRead).await);

        // Revoking `reader` removes Bob's collection read access immediately:
        // the node-wide grant is gone, so `read-document` goes with it.
        assert!(node
            .db
            .delete_nac_collection_relationship_as(&acting(ALICE), "Journal", "reader", BOB)
            .await
            .unwrap());
        assert!(!check(NodePermission::CollectionGet).await);
        assert!(!check(NodePermission::DocumentRead).await);
    })
    .unwrap()
}

/// What another caller commits between a collection grant's read and commit.
#[derive(Debug)]
enum RaceChange {
    RevokeAdmin(Did),
    DeleteCollection(String),
}

/// The one rival change the script commits at the next attempt's commit. The
/// slot is lock-free: `run` takes it at most once, so a re-run attempt finds it
/// empty and commits nothing, and `running` still blocks reentrant injection.
struct RaceScript {
    db: OnceCell<std::sync::Weak<DB>>,
    change: regolith::sync::Atom<Option<RaceChange>>,
    running: AtomicBool,
}

impl RaceScript {
    async fn run(&self) {
        let Some(db) = self.db.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        // `swap` unlinks the pending command, so this attempt commits it at
        // most once and the re-run that follows finds the slot empty.
        let change = self.change.swap(None);
        match &*change {
            Some(RaceChange::RevokeAdmin(target)) => {
                db.delete_nac_actor_relationship_as(&acting(OWNER), "admin", target.as_str())
                    .await
                    .unwrap();
            }
            Some(RaceChange::DeleteCollection(name)) => {
                db.delete_collection_as(&acting(OWNER), name).await.unwrap();
            }
            None => {}
        }
        self.running.store(false, Ordering::SeqCst);
    }
}

/// Intercepts the first `transact_retry` attempt right after the closure reads
/// its authority and collection, committing `RaceChange` before the attempt
/// commits so regolith detects the conflict and re-runs the decision.
struct RacingStore {
    inner: RegolithStore,
    script: Arc<RaceScript>,
}

impl Sealed for RacingStore {}

#[async_trait]
impl Store for RacingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> Result<RetryAttemptValue, RetryAttemptError> {
        let wrapped = RacingAttempt {
            inner: attempt,
            script: Arc::clone(&self.script),
        };
        self.inner.transact_retry(options, Box::new(wrapped)).await
    }
}

struct RacingAttempt {
    inner: RetryAttempt,
    script: Arc<RaceScript>,
}

impl storage::corekv::RetryAttemptFn for RacingAttempt {
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            let value = self.inner.run(retry).await?;
            // Attempt succeeded in memory and is about to commit: commit the
            // rival change first so regolith validates and retries.
            self.script.run().await;
            Ok(value)
        })
    }
}

/// `.revoke` (`INV_NoStaleGrant`): a grant whose granter's authority (node
/// `admin` + collection `owner`) is revoked before commit loses its commit,
/// re-decides on what committed, and is refused without writing a `reader`
/// tuple. Similarly, a concurrent collection delete aborts the grant and
/// refuses it with `collection '<name>' not found` leaving no orphan tuple.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.revoke")]
fn revoke_of_granters_authority_before_grant_commit_refuses_stale_grant() {
    workers::block_on(async {
        let script = Arc::new(RaceScript {
            db: OnceCell::new(),
            change: regolith::sync::Atom::new(None),
            running: AtomicBool::new(false),
        });
        let inner = RegolithStore::in_memory().unwrap();
        let store = Arc::new(RacingStore {
            inner,
            script: Arc::clone(&script),
        });
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let nac_store = Arc::new(PersistentZanzibarStore::from_store(store));
        let nac = Arc::new(NacManager::new_bound(
            nac_store,
            NacConfig::new().with_enabled(),
        ));
        nac.initialize(Some(&did(OWNER))).await.unwrap();
        db.set_nac_manager(nac.clone());
        script.db.set(Arc::downgrade(&db)).ok();

        // Race 1: Alice is an admin who owns `Raced`. Revoking Alice's admin
        // clears both her `admin` relation and her `owner` tuple on `Raced`.
        nac.add_admin(&did(OWNER), &did(ALICE)).await.unwrap();
        let created = db
            .add_collection(&acting(ALICE), &sdl("Raced"))
            .await
            .unwrap();
        let raced_id = created[0].collection_id.clone();

        script
            .change
            .store(Some(RaceChange::RevokeAdmin(did(ALICE))));
        let err = db
            .add_nac_collection_relationship_as(&acting(ALICE), "Raced", "reader", BOB)
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "not authorized to perform operation. Permission: add-nac-relation",
            "stale grant must be re-decided and refused after admin/owner revoke"
        );
        let txn = db.new_txn(true).await.unwrap();
        let zstore = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        assert!(
            zstore
                .get_relation_subjects(NODE_POLICY_ID, "collection", &raced_id, "reader")
                .await
                .unwrap()
                .is_empty(),
            "no stale reader tuple may land"
        );
        drop(zstore);
        drop(txn);

        // Race 2: Concurrent delete of `Raced` while node owner grants `reader`.
        script
            .change
            .store(Some(RaceChange::DeleteCollection("Raced".into())));
        let err = db
            .add_nac_collection_relationship_as(&acting(OWNER), "Raced", "reader", BOB)
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "collection 'Raced' not found",
            "grant racing a collection delete must re-decide and refuse"
        );
        let txn = db.new_txn(true).await.unwrap();
        let zstore = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        assert!(
            zstore
                .get_relation_subjects(NODE_POLICY_ID, "collection", &raced_id, "reader")
                .await
                .unwrap()
                .is_empty(),
            "no orphaned reader tuple may remain on a deleted collection"
        );
    })
    .unwrap()
}

/// A store decorator that counts the scans its transactions open on the
/// version index, which is what an unreadable collection's ID is resolved
/// with. Only the version prefix is counted, so a decision that reads nothing
/// else still counts zero.
struct VersionScanProbe {
    inner: Arc<RegolithStore>,
    scanned: Arc<AtomicUsize>,
}

impl Sealed for VersionScanProbe {}

#[async_trait]
impl Store for VersionScanProbe {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
        let inner = self.inner.new_txn(readonly).await?;
        Ok(Box::new(VersionScanTxn {
            inner,
            scanned: Arc::clone(&self.scanned),
        }))
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> Result<RetryAttemptValue, RetryAttemptError> {
        let wrapped = VersionScanAttempt {
            inner: attempt,
            scanned: Arc::clone(&self.scanned),
        };
        self.inner.transact_retry(options, Box::new(wrapped)).await
    }
}

struct VersionScanAttempt {
    inner: RetryAttempt,
    scanned: Arc<AtomicUsize>,
}

impl storage::corekv::RetryAttemptFn for VersionScanAttempt {
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            let mut counted = VersionScanRetryTxn {
                inner: retry,
                scanned: Arc::clone(&self.scanned),
            };
            self.inner.run(&mut counted).await
        })
    }
}

struct VersionScanRetryTxn<'a> {
    inner: &'a mut dyn storage::corekv::RetryTxn,
    scanned: Arc<AtomicUsize>,
}

impl Sealed for VersionScanRetryTxn<'_> {}

#[async_trait]
impl storage::corekv::RetryTxn for VersionScanRetryTxn<'_> {
    fn previous_conflict(&self) -> Option<storage::corekv::TransactionConflict> {
        self.inner.previous_conflict()
    }
    async fn get(&self, key: &[u8]) -> KvResult<Option<bytes::Bytes>> {
        self.inner.get(key).await
    }
    async fn has(&self, key: &[u8]) -> KvResult<bool> {
        self.inner.has(key).await
    }
    async fn set(&mut self, key: &[u8], value: &[u8]) -> KvResult<()> {
        self.inner.set(key, value).await
    }
    async fn delete(&mut self, key: &[u8]) -> KvResult<()> {
        self.inner.delete(key).await
    }
    fn begin_attempt_io(&mut self) -> KvResult<Box<dyn storage::corekv::RetryAttemptIO>> {
        Ok(Box::new(CountingAttemptIo {
            inner: self.inner.begin_attempt_io()?,
            scanned: Arc::clone(&self.scanned),
        }))
    }
    fn finish_attempt_io(
        &mut self,
        io: Box<dyn storage::corekv::RetryAttemptIO>,
        callbacks: storage::corekv::TxnCallbacks,
    ) -> KvResult<()> {
        // The wrapper unwraps itself in `into_any`, so the engine gets its own
        // capability back, as it does from every attempt IO decorator.
        self.inner.finish_attempt_io(io, callbacks)
    }
}

struct CountingAttemptIo {
    inner: Box<dyn storage::corekv::RetryAttemptIO>,
    scanned: Arc<AtomicUsize>,
}

impl Sealed for CountingAttemptIo {}

#[async_trait]
impl storage::corekv::Reader for CountingAttemptIo {
    async fn get(&self, key: &[u8]) -> KvResult<Option<bytes::Bytes>> {
        self.inner.get(key).await
    }

    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> KvResult<Option<bytes::Bytes>> {
        self.inner.get_parts(key, parts).await
    }

    async fn has(&self, key: &[u8]) -> KvResult<bool> {
        self.inner.has(key).await
    }

    async fn get_size(&self, key: &[u8]) -> KvResult<Option<usize>> {
        self.inner.get_size(key).await
    }

    async fn iterator(
        &self,
        options: storage::corekv::IterOptions,
    ) -> KvResult<Box<dyn storage::corekv::Iterator>> {
        if options.prefix().is_some_and(|prefix| {
            prefix.ends_with(CollectionVersionKey::version_prefix().as_slice())
        }) {
            self.scanned.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.iterator(options).await
    }
}

#[async_trait]
impl storage::corekv::Writer for CountingAttemptIo {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> KvResult<()> {
        self.inner.merge_shared(key, operand).await
    }

    async fn append_shared(
        &self,
        log: &storage::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> KvResult<()> {
        self.inner.append_shared(log, entry, once_key).await
    }

    async fn truncate_log_shared(
        &self,
        log: &storage::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> KvResult<()> {
        self.inner.truncate_log_shared(log, positions).await
    }

    async fn appended(&self, log: &storage::corekv::AppendLog) -> KvResult<Vec<Vec<u8>>> {
        self.inner.appended(log).await
    }

    async fn set_shared(&self, key: &[u8], value: &[u8]) -> KvResult<()> {
        self.inner.set_shared(key, value).await
    }

    async fn delete_shared(&self, key: &[u8]) -> KvResult<()> {
        self.inner.delete_shared(key).await
    }
}

impl storage::corekv::RetryAttemptIO for CountingAttemptIo {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self.inner.into_any()
    }

    fn set_savepoint(&mut self) -> KvResult<()> {
        self.inner.set_savepoint()
    }

    fn rollback_to_savepoint(&mut self) -> KvResult<()> {
        self.inner.rollback_to_savepoint()
    }

    fn release_savepoint(&mut self) -> KvResult<()> {
        self.inner.release_savepoint()
    }
}

struct VersionScanTxn {
    inner: Box<dyn Txn>,
    scanned: Arc<AtomicUsize>,
}

impl Sealed for VersionScanTxn {}

#[async_trait]
impl storage::corekv::Reader for VersionScanTxn {
    async fn get(&self, key: &[u8]) -> KvResult<Option<bytes::Bytes>> {
        self.inner.get(key).await
    }

    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> KvResult<Option<bytes::Bytes>> {
        self.inner.get_parts(key, parts).await
    }

    async fn has(&self, key: &[u8]) -> KvResult<bool> {
        self.inner.has(key).await
    }

    async fn get_size(&self, key: &[u8]) -> KvResult<Option<usize>> {
        self.inner.get_size(key).await
    }

    async fn iterator(
        &self,
        options: storage::corekv::IterOptions,
    ) -> KvResult<Box<dyn storage::corekv::Iterator>> {
        if options.prefix().is_some_and(|prefix| {
            prefix.ends_with(CollectionVersionKey::version_prefix().as_slice())
        }) {
            self.scanned.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.iterator(options).await
    }
}

#[async_trait]
impl storage::corekv::Writer for VersionScanTxn {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> KvResult<()> {
        self.inner.merge_shared(key, operand).await
    }
    async fn set_shared(&self, key: &[u8], value: &[u8]) -> KvResult<()> {
        self.inner.set_shared(key, value).await
    }
    async fn delete_shared(&self, key: &[u8]) -> KvResult<()> {
        self.inner.delete_shared(key).await
    }
}

#[async_trait]
impl Txn for VersionScanTxn {
    async fn commit(self: Box<Self>) -> KvResult<()> {
        self.inner.commit().await
    }

    fn set_savepoint(&mut self) -> KvResult<()> {
        self.inner.set_savepoint()
    }

    fn rollback_to_savepoint(&mut self) -> KvResult<()> {
        self.inner.rollback_to_savepoint()
    }

    fn release_savepoint(&mut self) -> KvResult<()> {
        self.inner.release_savepoint()
    }

    fn discard(self: Box<Self>) {
        self.inner.discard()
    }

    fn on_commit(&mut self, callback: storage::corekv::OnCommit) -> KvResult<()> {
        self.inner.on_commit(callback)
    }

    fn before_commit(&mut self, callback: storage::corekv::BeforeCommit) {
        self.inner.before_commit(callback)
    }

    fn on_abort(&mut self, callback: storage::corekv::OnAbort) {
        self.inner.on_abort(callback)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn is_readonly(&self) -> bool {
        self.inner.is_readonly()
    }

    fn callback_count(&self) -> usize {
        self.inner.callback_count()
    }
}
