//! A collection's `owner` tuple, written when it is added, removed when it is
//! deleted, and cleared when the DID's node `admin` relation is revoked.
//!
//! Requirement: `defra.acp.nac_collection_scope` (`create`, `owner_recorded`,
//! `delete`, `batches`, `views`, `no_owner`, `owner_vs_admin`). Testo checks
//! the permissions callers receive; these tests also inspect the stored tuples.

use std::sync::Arc;

use acp::nac::NodePermission;
use acp::{PersistentZanzibarStore, Subject, ZanzibarStore};
use db::nac::NacConfig;
use db::txn::registry::DbTransactionRegistry;
use db::{NacManager, DB};
use defra_core::RequestContext;
use identity::Did;
use query::txn::TransactionRegistry;
use storage::RegolithStore;

/// The NAC policy the store holds under this ID.
const NODE_POLICY_ID: &str = "defra-nac-policy";
pub(crate) const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
pub(crate) const ALICE: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
pub(crate) const BOB: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

pub(crate) fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

fn acting(value: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(value.to_owned()))
}

/// A node whose NAC manager is bound to the database's store, as the real
/// node wires it, so a write in a database transaction lands in it.
struct Node {
    db: Arc<DB>,
    nac: Arc<NacManager<PersistentZanzibarStore>>,
}

async fn node(config: NacConfig) -> Node {
    node_over(config, None).await
}

/// A node whose own identity is the key `node_identity` names.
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

/// The DID a node built here takes as its own identity.
fn node_did(node: &Node) -> Did {
    node.db.node_did().expect("this node has an identity")
}

impl Node {
    /// The collection IDs whose `relation` names `subject`, read the way the
    /// admin revoke reads them: through the subject-first index of a database
    /// transaction (the standalone store refuses a deciding scan).
    async fn objects(&self, relation: &str, subject: &Did) -> Vec<String> {
        let txn = self.db.new_txn(true).await.unwrap();
        let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        let mut found = store
            .objects_with_relation_subject(
                NODE_POLICY_ID,
                "collection",
                relation,
                &Subject::Entity(subject.clone()),
            )
            .await
            .unwrap();
        drop(store);
        drop(txn);
        found.sort();
        found
    }

    async fn owners(&self, subject: &Did) -> Vec<String> {
        self.objects("owner", subject).await
    }

    /// The collection IDs whose `relation` names `subject`, read from the
    /// tuples themselves: only `owner` carries a subject-first index entry,
    /// so every other relation is read by scanning its policy's tuples.
    async fn tuples(&self, relation: &str, subject: &Did) -> Vec<String> {
        use storage::corekv::IterOptions;
        let txn = self.db.new_txn(true).await.unwrap();
        let acpstore = txn.acpstore().unwrap();
        let mut iter = acpstore
            .iterator(
                IterOptions::new()
                    .with_prefix(format!("/zanzibar/{NODE_POLICY_ID}/rel/").into_bytes()),
            )
            .await
            .unwrap();
        let mut found = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            let ok: acp::Relationship = match serde_json::from_slice(&pair.value) {
                Ok(rel) => rel,
                Err(_) => continue,
            };
            if ok.resource == "collection"
                && ok.relation == relation
                && ok.subject == Subject::Entity(subject.clone())
            {
                found.push(ok.object_id);
            }
        }
        drop(iter);
        drop(txn);
        found.sort();
        found
    }

    async fn grant(&self, relation: NodePermission, target: &Did) {
        self.nac
            .add_permission_grant(&did(OWNER), target, relation)
            .await
            .unwrap();
    }

    /// A relation on a collection, written with its subject-first index
    /// entry as the node's relationship call writes it.
    async fn grant_relation(&self, object_id: &str, relation: &str, target: &Did) {
        let rel = acp::Relationship::with_entity("collection", object_id, relation, target.clone());
        let txn = self.db.new_txn(false).await.unwrap();
        let store = acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore().unwrap());
        store
            .store_relationship(NODE_POLICY_ID, &rel)
            .await
            .unwrap();
        drop(store);
        txn.commit().await.unwrap();
    }

    async fn grant_reader(&self, object_id: &str, target: &Did) {
        self.grant_relation(object_id, "reader", target).await;
    }

    async fn add_admin(&self, target: &Did) {
        self.nac.add_admin(&did(OWNER), target).await.unwrap();
    }
}

/// A collection add writes no node-object tuple, so it does not withdraw or
/// rebuild the edge snapshot every edge check reads.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_recorded")]
fn adding_a_collection_does_not_withdraw_the_edge_snapshot() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        let before = node.nac.edge_generation();
        node.db
            .add_collection(&acting(ALICE), &sdl("Snapshot"))
            .await
            .unwrap();
        assert_eq!(
            node.nac.edge_generation(),
            before,
            "a collection tuple is not in the edge snapshot"
        );
    })
    .unwrap()
}

fn sdl(name: &str) -> String {
    format!("type {name} {{ value: String }}")
}

/// `.create`: a DID holding only `create-collection` adds a collection, and a
/// DID holding neither `create-collection` nor `patch-collection` is refused
/// naming `patch-collection`, the permission the add was checked against
/// before. A `patch-collection` holder alone still adds one.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn create_collection_alone_allows_the_add_and_neither_is_refused_as_patch() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;

        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("OnlyCreate"))
            .await
            .expect("create-collection alone lets its holder add a collection");
        assert_eq!(created.len(), 1);

        let refused = node
            .db
            .add_collection(&acting(BOB), &sdl("NoGrant"))
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "not authorized to perform operation. Permission: patch-collection"
        );

        // The compatibility arm: `patch-collection` alone still adds one.
        node.grant(NodePermission::CollectionPatch, &did(BOB)).await;
        node.db
            .add_collection(&acting(BOB), &sdl("PatchHolder"))
            .await
            .expect("patch-collection alone lets its holder add a collection");

        // A keep-same add is decided again in its creating transaction. The
        // revoke below deletes ALICE's grant tuple at its key, so no edge
        // refresh is owed and the snapshot the early check reads still holds
        // the grant, as it does between a revoke's commit and its
        // asynchronous refresh: only `require_add_permission_in_txn` can
        // refuse this add.
        let grant = acp::Relationship::with_entity(
            "node",
            "singleton",
            NodePermission::CollectionCreate.as_str(),
            did(ALICE),
        );
        let revoke = node.db.new_txn(false).await.unwrap();
        revoke
            .acpstore()
            .unwrap()
            .delete(format!("/zanzibar/{NODE_POLICY_ID}{}", grant.storage_key()).as_bytes())
            .await
            .unwrap();
        revoke.commit().await.unwrap();
        assert!(
            node.nac
                .check_any_permission(
                    &did(ALICE),
                    &[
                        NodePermission::CollectionCreate,
                        NodePermission::CollectionPatch
                    ],
                )
                .await
                .unwrap(),
            "the early check still grants ALICE from the edge snapshot"
        );
        let refused = node
            .db
            .add_collection_with(&acting(ALICE), &sdl("Kept"), schema::IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "not authorized to perform operation. Permission: patch-collection",
            "a keep-same add is decided in its creating transaction"
        );
    })
    .unwrap()
}

/// `.create`: the wildcard holds `create-collection` only once it is granted,
/// and then an anonymous caller may add a collection.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn create_collection_granted_to_the_wildcard_lets_an_anonymous_caller_add() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;

        let refused = node
            .db
            .add_collection(&RequestContext::default(), &sdl("Anonymous"))
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "not authorized to perform operation. Permission: patch-collection"
        );

        node.grant(NodePermission::CollectionCreate, &Did::wildcard())
            .await;
        node.db
            .add_collection(&RequestContext::default(), &sdl("Anonymous"))
            .await
            .expect("the wildcard holds create-collection now");
    })
    .unwrap()
}

/// `.owner_recorded`: the add writes an `owner` tuple for the adding DID in the
/// collection's own transaction, and a discarded transaction leaves neither
/// the collection nor the tuple.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_recorded")]
fn the_creator_owns_what_it_adds_in_the_same_transaction() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;

        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("Owned"))
            .await
            .unwrap();
        let id = created[0].collection_id.clone();
        assert_eq!(node.owners(&did(ALICE)).await, vec![id.clone()]);

        // The explicit-transaction add commits its owner tuple with the
        // collection, in the same transaction.
        let registry = DbTransactionRegistry::new(Arc::clone(&node.db));
        let handle = registry.begin_as(&acting(ALICE), false).await.unwrap();
        let committed = registry
            .add_collection(
                &acting(ALICE),
                handle.as_str(),
                &sdl("InTxn"),
                schema::IfExists::Refuse,
            )
            .await
            .unwrap();
        let in_txn_id = committed[0].collection_id.clone();
        registry.commit_as(&acting(ALICE), &handle).await.unwrap();
        let mut expected = vec![id.clone(), in_txn_id.clone()];
        expected.sort();
        assert_eq!(
            node.owners(&did(ALICE)).await,
            expected,
            "the explicit add committed its owner"
        );

        // A transaction that never commits leaves no collection and no tuple:
        // the owner write is in the add's transaction.
        let handle = registry.begin_as(&acting(ALICE), false).await.unwrap();
        registry
            .add_collection(
                &acting(ALICE),
                handle.as_str(),
                &sdl("Discarded"),
                schema::IfExists::Refuse,
            )
            .await
            .unwrap();
        registry.discard_as(&acting(ALICE), &handle).await.unwrap();
        assert_eq!(
            node.owners(&did(ALICE)).await,
            expected,
            "the discarded add wrote no owner"
        );

        // A keep-same add of an existing collection keeps its owner, and a
        // keep-same add of a missing one records its creator as owner.
        node.db
            .add_collection_with(&acting(ALICE), &sdl("Owned"), schema::IfExists::KeepSame)
            .await
            .unwrap();
        assert_eq!(
            node.owners(&did(ALICE)).await,
            expected,
            "keeping a collection keeps its owner"
        );
        let missing = node
            .db
            .add_collection_with(
                &acting(ALICE),
                &sdl("MissingThenAdded"),
                schema::IfExists::KeepSame,
            )
            .await
            .unwrap();
        let missing_id = missing[0].collection_id.clone();
        let mut with_missing = expected.clone();
        with_missing.push(missing_id);
        with_missing.sort();
        assert_eq!(
            node.owners(&did(ALICE)).await,
            with_missing,
            "a keep-same add of a missing collection records its owner"
        );

        // Disabled then re-enabled: no owner is recorded while NAC is off.
        node.nac
            .disable_as(&db::NacCaller {
                identity: Some(did(OWNER)),
                node: None,
            })
            .await
            .unwrap();
        node.db
            .add_collection(&acting(BOB), &sdl("WhileOff"))
            .await
            .unwrap();
        node.nac
            .re_enable_as(&db::NacCaller {
                identity: Some(did(OWNER)),
                node: None,
            })
            .await
            .unwrap();
        assert!(
            node.owners(&did(BOB)).await.is_empty(),
            "an add while NAC is off records no owner"
        );
    })
    .unwrap()
}

/// `.no_owner`: the node's own identity, an anonymous caller and a node with
/// NAC off write no `owner` tuple.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.no_owner")]
fn the_node_an_anonymous_caller_and_a_nac_off_node_write_no_owner() {
    workers::block_on(async {
        let node = node_with_identity(
            NacConfig::new().with_enabled(),
            identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap(),
        )
        .await;
        let node_identity = node_did(&node);
        node.db
            .add_collection(&acting(node_identity.as_str()), &sdl("NodeOwned"))
            .await
            .expect("the node's own identity adds a collection");
        assert!(
            node.owners(&node_identity).await.is_empty(),
            "the node owns nothing"
        );

        node.grant(NodePermission::CollectionCreate, &Did::wildcard())
            .await;
        node.db
            .add_collection(&RequestContext::default(), &sdl("Anonymous"))
            .await
            .unwrap();
        assert!(
            node.owners(&Did::wildcard()).await.is_empty(),
            "an anonymous caller owns nothing"
        );

        // NAC off: the add records no owner, so enabling it later hands none.
        let off = node_over(NacConfig::default(), None).await;
        off.db
            .add_collection(&acting(BOB), &sdl("BeforeNac"))
            .await
            .unwrap();
        assert!(off.owners(&did(BOB)).await.is_empty());
    })
    .unwrap()
}

/// `.no_owner`: a manager that cannot bind the database's transaction (the
/// `create_memory_nac_manager` fixture) with NAC off records no owner and has
/// no relation to clear, so a named add and its delete both run. With NAC
/// enabled the add refuses rather than record an owner outside its
/// transaction, or decide the add outside it: the refusal is the typed
/// `UnboundTransaction`, not its text.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.no_owner")]
fn an_unbound_manager_with_nac_off_adds_and_deletes_a_collection() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc_with_options(store, db::DbOptions::default()).unwrap());
        db.set_nac_manager(Arc::new(
            db::create_memory_nac_manager(NacConfig::default()),
        ));
        db.add_collection(&acting(ALICE), &sdl("Unbound"))
            .await
            .expect("a named add records no owner with NAC off");
        db.delete_collection_as(&acting(ALICE), "Unbound")
            .await
            .expect("a delete has no relation to clear through an unbound manager");

        // The node's own identity holds every permission before either read,
        // so only the owner write can refuse a named add.
        let enabled = Arc::new(db::create_memory_nac_manager(
            NacConfig::new().with_enabled(),
        ));
        enabled.initialize(Some(&did(OWNER))).await.unwrap();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc_with_options(store, db::DbOptions::default()).unwrap());
        db.set_nac_manager(enabled);
        let refused = db
            .add_collection(&acting(OWNER), &sdl("UnboundOwned"))
            .await
            .unwrap_err();
        assert!(
            matches!(
                refused,
                db::Error::AddCollection(db::AddCollectionError::Nac(
                    db::nac::error::Error::UnboundTransaction { .. }
                ))
            ),
            "an enabled unbound manager refuses the owner write as a typed NAC error: {refused:?}"
        );
    })
    .unwrap()
}

/// The add's permission read is the deciding scan of a caller that holds
/// nothing: a manager that cannot bind the creating transaction decides it
/// outside the transaction, where a revoke committed after the read would not
/// abort the add. It refuses with the typed `UnboundTransaction` instead, so
/// an anonymous add cannot commit past its revoked grant. `MemoryZanzibarStore`
/// cannot bind a transaction, and its checks read outside one.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn an_unbound_enabled_manager_refuses_the_permission_read() {
    workers::block_on(async {
        let enabled = Arc::new(db::create_memory_nac_manager(
            NacConfig::new().with_enabled(),
        ));
        enabled.initialize(Some(&did(OWNER))).await.unwrap();
        // The wildcard holds `create-collection`, as a grant lets an anonymous
        // caller add. Without the fix the add reads it outside the creating
        // transaction and commits.
        enabled
            .add_permission_grant(
                &did(OWNER),
                &Did::wildcard(),
                NodePermission::CollectionCreate,
            )
            .await
            .unwrap();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc_with_options(store, db::DbOptions::default()).unwrap());
        db.set_nac_manager(enabled);

        let refused = db
            .add_collection(&RequestContext::default(), &sdl("Anonymous"))
            .await
            .unwrap_err();
        assert!(
            matches!(
                refused,
                db::Error::AddCollection(db::AddCollectionError::Nac(
                    db::nac::error::Error::UnboundTransaction { .. }
                ))
            ),
            "the decision needs the creating transaction: {refused:?}"
        );
        assert!(
            db.list_collections().unwrap().is_empty(),
            "nothing was added"
        );
    })
    .unwrap()
}

/// `.delete`: deleting a collection removes every relation on it in the
/// delete's transaction.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.delete")]
fn deleting_a_collection_removes_every_relation_on_it() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        // Deleting still checks `patch-collection` in this phase; owner-only
        // delete enforcement is #3883.
        node.grant(NodePermission::CollectionPatch, &did(ALICE))
            .await;
        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("Doomed"))
            .await
            .unwrap();
        let id = created[0].collection_id.clone();
        node.grant_reader(&id, &did(BOB)).await;
        assert_eq!(node.owners(&did(ALICE)).await, vec![id.clone()]);
        assert_eq!(node.tuples("reader", &did(BOB)).await, vec![id.clone()]);

        node.db
            .delete_collection_as(&acting(ALICE), "Doomed")
            .await
            .unwrap();
        assert!(
            !node.owners(&did(ALICE)).await.contains(&id),
            "owner removed"
        );
        assert!(
            !node.tuples("reader", &did(BOB)).await.contains(&id),
            "reader removed"
        );

        // A collection with two versions, deleted active-only: its relations
        // stay while the older version remains. Reverting the other-version
        // guard in `delete_one_collection` fails this.
        let two = node
            .db
            .add_collection(&acting(ALICE), &sdl("TwoVersions"))
            .await
            .unwrap();
        let two_id = two[0].collection_id.clone();
        let two_version = two[0].version_id.clone();
        node.grant_reader(&two_id, &did(BOB)).await;
        let patch = format!(
            r#"[{{"op": "add", "path": "/{two_version}/Fields/-", "value": {{"Name": "extra", "Kind": "String"}}}}]"#
        );
        node.db
            .patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
        let versioned = node
            .db
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .filter(|version| version.collection_id == two_id)
            .count();
        assert_eq!(versioned, 2, "the patch added a second version");

        let versions_of_two: Vec<_> = node
            .db
            .get_all_collection_versions()
            .await
            .unwrap()
            .into_iter()
            .filter(|version| version.collection_id == two_id)
            .collect();
        let older = versions_of_two
            .iter()
            .find(|version| !version.is_active)
            .expect("the patch kept the older version")
            .version_id
            .clone();
        // Deleting by name removes only the active version.
        node.db
            .delete_collection_as(&acting(ALICE), "TwoVersions")
            .await
            .unwrap();
        assert_eq!(
            node.owners(&did(ALICE)).await,
            vec![two_id.clone()],
            "deleting only the active version keeps the relations"
        );
        assert_eq!(node.tuples("reader", &did(BOB)).await, vec![two_id.clone()]);

        // Deleting the version that remains takes the relations.
        node.db
            .delete_collection_version_as(&acting(ALICE), &older, &[])
            .await
            .unwrap();
        assert!(
            node.owners(&did(ALICE)).await.is_empty(),
            "the batch delete took the last version's relations"
        );
    })
    .unwrap()
}

/// `.owner_vs_admin`: an add racing a `remove_admin` by the same DID cannot
/// commit an owner the revoke missed: the add writes the `owner` tuple the
/// validated revoke scan covers, so one of the two loses its commit and the
/// revoke reads the owner the add wrote.
///
/// A client cannot order the two commits, so this accepts either settlement.
/// The two tests after it run each order on its own, which is where the
/// revoke-first refusal and the add-first ownership are actually checked.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn an_add_racing_an_admin_revoke_reaches_a_settled_owner() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.add_admin(&did(ALICE)).await;

        let (alice, owner) = (acting(ALICE), acting(OWNER));
        let racing = sdl("Racing");
        let add = node.db.add_collection(&alice, &racing);
        let revoke = node
            .db
            .delete_nac_actor_relationship_as(&owner, "admin", ALICE);
        let (added, revoked) = futures::join!(add, revoke);
        revoked.expect("the revoke commits, whichever order the add takes");

        // The add commits beside the revoke, which re-runs and clears the
        // owner it wrote, or it is refused once ALICE no longer holds the
        // permission. Both settle the same way: no owner survives.
        if let Ok(created) = &added {
            assert_eq!(created.len(), 1, "the add answers with its collection");
            assert_eq!(created[0].name, "Racing");
        }
        assert!(
            node.owners(&did(ALICE)).await.is_empty(),
            "the revoke cleared every owner the add wrote, whichever ran first"
        );
    })
    .unwrap()
}

/// `.owner_vs_admin`, the revoke first: once the revoke commits, ALICE holds
/// neither `admin` nor the collection, so the add is refused naming
/// `patch-collection` and stores nothing.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn an_admin_revoke_before_the_add_refuses_it() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.add_admin(&did(ALICE)).await;
        node.db
            .delete_nac_actor_relationship_as(&acting(OWNER), "admin", ALICE)
            .await
            .unwrap();

        let refused = node
            .db
            .add_collection(&acting(ALICE), &sdl("Racing"))
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("patch-collection"),
            "an add after the revoke is refused naming `patch-collection`: {refused}"
        );
        assert!(
            node.db.get_collection("Racing").unwrap().is_none(),
            "a refused add stores no collection"
        );
    })
    .unwrap()
}

/// `.owner_vs_admin`, the add first: the add commits and records ALICE as the
/// collection's owner, and a revoke that commits after it takes that owner
/// with it.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn an_admin_revoke_after_the_add_takes_the_owner_it_recorded() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.add_admin(&did(ALICE)).await;
        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("Racing"))
            .await
            .unwrap();
        let id = created[0].collection_id.clone();
        assert_eq!(
            node.owners(&did(ALICE)).await,
            vec![id],
            "the add recorded its creator as the owner"
        );

        node.db
            .delete_nac_actor_relationship_as(&acting(OWNER), "admin", ALICE)
            .await
            .unwrap();
        assert!(
            node.owners(&did(ALICE)).await.is_empty(),
            "the revoke took the ownership the add recorded"
        );
    })
    .unwrap()
}

/// `.batches`: a batch delete removes the relations of every collection it
/// removes, in the one transaction, and an explicit-transaction batch delete
/// does too; a JSON patch that removes a collection's last version takes its
/// relations with it.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.batches")]
fn a_batch_and_a_patch_take_a_removed_collections_relations_with_it() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        // A patch is still gated by `patch-collection` alone in this phase.
        node.grant(NodePermission::CollectionPatch, &did(ALICE))
            .await;
        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("Patched"))
            .await
            .unwrap();
        let id = created[0].collection_id.clone();
        assert_eq!(node.owners(&did(ALICE)).await, vec![id.clone()]);

        // A JSON patch that removes the collection's last version takes its
        // relations with it, in that transaction.
        let patch = format!(
            r#"[{{"op": "remove", "path": "/{id}"}}]"#,
            id = created[0].version_id
        );
        node.db
            .patch_collection(&acting(ALICE), &patch, None)
            .await
            .unwrap();
        assert!(
            node.owners(&did(ALICE)).await.is_empty(),
            "a patch removing the last version takes its owner"
        );

        // A batch delete over two collections A owns, in one explicit
        // transaction, takes both collections' relations.
        let mut batch_ids = Vec::new();
        for name in ["BatchedOne", "BatchedTwo"] {
            let made = node
                .db
                .add_collection(&acting(ALICE), &sdl(name))
                .await
                .unwrap();
            let made_id = made[0].collection_id.clone();
            node.grant_reader(&made_id, &did(BOB)).await;
            batch_ids.push(made_id);
        }
        batch_ids.sort();
        assert_eq!(node.owners(&did(ALICE)).await, batch_ids);

        let registry = DbTransactionRegistry::new(Arc::clone(&node.db));
        let handle = registry.begin_as(&acting(ALICE), false).await.unwrap();
        registry
            .delete_collections_in_txn_as(
                &acting(ALICE),
                handle.as_str(),
                vec!["BatchedOne".into(), "BatchedTwo".into()],
                false,
            )
            .await
            .unwrap();
        registry.commit_as(&acting(ALICE), &handle).await.unwrap();
        assert!(
            node.owners(&did(ALICE)).await.is_empty(),
            "the explicit batch delete took every removed collection's owner"
        );
        assert!(
            node.tuples("reader", &did(BOB)).await.is_empty(),
            "and every other relation"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch_replacement")]
fn replacement_patch_records_only_the_creator_in_the_patch_transaction() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        let alice = acting(ALICE);
        let mut version = node
            .db
            .add_collection(&alice, &sdl("Replaced"))
            .await
            .unwrap()
            .remove(0);
        node.grant_reader(&version.collection_id, &did(BOB)).await;
        let old_id = version.version_id;
        let block =
            schema::generate_collection_block_full(None, &[], 2, &[old_id.parse().unwrap()])
                .unwrap();
        let txn = node.db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        version.version_id = block.cid.to_string();
        let patch = serde_json::json!([
            {"op":"remove", "path":format!("/{old_id}")},
            {"op":"add", "path":format!("/{}",block.cid), "value":version},
        ]);
        let registry = DbTransactionRegistry::new(node.db.clone());
        let handle = registry.begin_as(&alice, false).await.unwrap();
        registry
            .patch_collection_in_txn_as(&alice, handle.as_str(), &patch.to_string(), None)
            .await
            .unwrap();
        let selected = registry
            .select_collections_in_txn_as(
                &alice,
                handle.as_str(),
                &schema::CollectionSelector {
                    version_id: Some(version.version_id.clone()),
                    ..Default::default()
                },
            )
            .await
            .expect("the creator can read the replacement before commit");
        assert_eq!(selected[0].version_id, version.version_id);
        assert_eq!(
            node.tuples("reader", &did(BOB)).await,
            vec![version.collection_id.clone()]
        );
        registry.commit_as(&alice, &handle).await.unwrap();
        assert_eq!(node.owners(&did(ALICE)).await, vec![version.collection_id]);
        assert!(node.tuples("reader", &did(BOB)).await.is_empty());
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch_replacement")]
fn patching_a_surviving_sibling_preserves_every_relation() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        let users = node
            .db
            .add_collection(&acting(ALICE), "type Users { name: String }")
            .await
            .unwrap()
            .remove(0);
        node.grant_reader(&users.collection_id, &did(BOB)).await;
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[users.version_id.parse().unwrap()],
        )
        .unwrap();
        let txn = node.db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        // An admin other than the creator installs a second active definition,
        // then removes only its inactive sibling in a separate patch.
        let second = serde_json::json!([
            {"op":"copy","from":"/Users","path":"/NewUsers"},
            {"op":"replace","path":"/NewUsers/VersionID","value":block.cid.to_string()},
            {"op":"replace","path":"/Users/IsActive","value":false},
        ]);
        let remove = serde_json::json!([
            {"op":"remove","path":format!("/{}", users.version_id)}
        ]);
        for patch in [second, remove] {
            node.db
                .patch_collection(&acting(OWNER), &patch.to_string(), None)
                .await
                .unwrap();
            assert_eq!(
                node.db.require_collection("Users").unwrap().version_id(),
                block.cid.to_string()
            );
            assert_eq!(
                node.owners(&did(ALICE)).await,
                [users.collection_id.as_str()]
            );
            assert!(node.owners(&did(OWNER)).await.is_empty());
            assert_eq!(
                node.tuples("reader", &did(BOB)).await,
                [users.collection_id.as_str()]
            );
        }
    })
    .unwrap();
}

/// `.views`: a view's collections record the adder's owner like any add.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.views")]
fn a_views_collections_record_their_owner() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.grant(NodePermission::CollectionCreate, &did(ALICE))
            .await;
        // The view call is gated as `add-view`, as in Go.
        node.grant(NodePermission::ViewAdd, &did(ALICE)).await;
        node.db
            .add_collection(&acting(ALICE), "type Orders { total: Int }")
            .await
            .unwrap();

        let select = query::parse_query_with_limits(
            "query { Orders { total } }",
            None,
            query::QueryLimits::default(),
        )
        .unwrap()
        .remove(0);
        let mut view = query::parse_sdl("type Totals { total: Int }")
            .unwrap()
            .remove(0);
        view.query = Some(schema::QuerySource::new(query::select_to_go_json(&select)));

        // Through the view call the HTTP edge runs, not the low-level create.
        let registry = DbTransactionRegistry::new(Arc::clone(&node.db));
        let handle = registry.begin_as(&acting(ALICE), false).await.unwrap();
        let created = registry
            .add_view_in_txn(
                &acting(ALICE),
                handle.as_str(),
                vec![view],
                None,
                Some(did(ALICE)),
                Vec::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        registry.commit_as(&acting(ALICE), &handle).await.unwrap();
        let id = created[0].collection_id.clone();
        assert!(
            node.owners(&did(ALICE)).await.contains(&id),
            "the view's collection records the adder's owner"
        );
    })
    .unwrap()
}

/// `.owner_vs_admin`: revoking a DID's node `admin` relation removes the
/// collection `owner` tuples it holds, and leaves its other collection
/// relations; revoking another node relation leaves ownership alone.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn revoking_admin_takes_the_ownership_it_created_and_keeps_other_relations() {
    workers::block_on(async {
        let node = node(NacConfig::new().with_enabled()).await;
        node.add_admin(&did(ALICE)).await;
        let created = node
            .db
            .add_collection(&acting(ALICE), &sdl("AdminsOwn"))
            .await
            .unwrap();
        let id = created[0].collection_id.clone();
        node.grant_reader(&id, &did(ALICE)).await;
        // A second collection owned by another DID survives Alice's revoke.
        node.grant(NodePermission::CollectionCreate, &did(BOB))
            .await;
        let bob_owned = node
            .db
            .add_collection(&acting(BOB), &sdl("BobsOwn"))
            .await
            .unwrap();
        let bob_id = bob_owned[0].collection_id.clone();
        let mut expected_alice = vec![id.clone()];
        expected_alice.sort();
        assert_eq!(node.owners(&did(ALICE)).await, expected_alice);

        // Revoking another node relation leaves ownership alone.
        node.grant(NodePermission::DocumentRead, &did(ALICE)).await;
        node.nac
            .remove_permission_grant(&did(OWNER), &did(ALICE), NodePermission::DocumentRead)
            .await
            .unwrap();
        assert_eq!(node.owners(&did(ALICE)).await, vec![id.clone()]);

        // Revoked through the DB call the node's relationship route runs.
        node.db
            .delete_nac_actor_relationship_as(&acting(OWNER), "admin", ALICE)
            .await
            .unwrap();
        assert!(
            node.owners(&did(ALICE)).await.is_empty(),
            "ownership went with admin"
        );
        assert_eq!(
            node.tuples("reader", &did(ALICE)).await,
            vec![id],
            "the other collection relation stayed"
        );
        assert_eq!(
            node.owners(&did(BOB)).await,
            vec![bob_id],
            "another DID's ownership survives the revoke"
        );
    })
    .unwrap()
}
