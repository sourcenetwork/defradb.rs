//! What a join needs before anything is read: one owner, an identity,
//! document access control, and collections that have an object to join.

use super::*;

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_join_needs_one_owner_an_identity_and_document_access_control() {
    workers::block_on(async {
        let (db, _acp, _id) = node_with_ledger_owned_by(ALICE).await;
        let refused = |context: RequestContext| {
            let db = Arc::clone(&db);
            async move {
                db.add_collection_with(&context, LEDGER, IfExists::Refuse)
                    .await
                    .unwrap_err()
                    .to_string()
            }
        };
        assert_eq!(
            refused(joining(BOB, "")).await,
            "joining an existing collection requires the DID of its owner"
        );
        assert_eq!(
            refused(joining(BOB, "*")).await,
            "joining an existing collection requires one owner DID, not a wildcard"
        );
        assert!(refused(joining(BOB, "alice"))
            .await
            .starts_with("joining an existing collection requires the DID of its owner: "));
        let anonymous = RequestContext::default().with_collection_registration(
            CollectionRegistration::JoinExisting {
                expected_owner: ALICE.to_owned(),
            },
        );
        assert_eq!(
            refused(anonymous).await,
            "joining an existing collection requires an identity"
        );
        assert!(!has(&db, "Ledger"));

        let plain = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let error = plain
            .add_collection_with(&joining(BOB, ALICE), LEDGER, IfExists::Refuse)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "joining an existing collection requires document access control"
        );
        assert!(!has(&plain, "Ledger"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn every_declared_collection_must_be_branchable_under_a_policy() {
    workers::block_on(async {
        let (db, acp, id) = node_with_ledger_owned_by(ALICE).await;
        let cases = [
            (
                r#"type Plain @policy(id: "p1", resource: "ledger") { entry: String }"#.to_owned(),
                "Plain",
            ),
            ("type Open @branchable { entry: String }".to_owned(), "Open"),
            // One plain collection beside a joinable one fails them both.
            (format!("{LEDGER} type Notes {{ text: String }}"), "Notes"),
        ];
        for (sdl, name) in cases {
            let error = db
                .add_collection_with(&joining(BOB, ALICE), &sdl, IfExists::Refuse)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "joining an existing collection requires @branchable and @policy. Name: {name}"
                ),
                "{sdl}"
            );
            assert!(db.list_collections().unwrap().is_empty(), "{sdl}");
        }
        assert_eq!(owner_of(acp.as_ref(), &id).await.as_deref(), Some(ALICE));
    })
    .unwrap()
}

/// A node with node access control on, where only Alice may add
/// collections, and no document access control yet.
async fn node_where_only_alice_adds() -> (Arc<RegolithStore>, Arc<DB>, DbTransactionRegistry) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let nac = Arc::new(db::NacManager::new_bound(
        Arc::new(acp::PersistentZanzibarStore::from_store(store.clone())),
        db::nac::NacConfig::new().with_enabled(),
    ));
    nac.initialize(Some(&did(ALICE))).await.unwrap();
    db.set_nac_manager(nac);
    let registry = DbTransactionRegistry::new(Arc::clone(&db));
    (store, db, registry)
}

fn install_document_acp(db: &DB, store: Arc<RegolithStore>) {
    db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
        acp::PersistentZanzibarStore::from_store(store),
    ))));
}

/// What `context` is refused with when it adds the ledger, on each path: in
/// autocommit and in an explicit transaction, refusing and keeping a
/// collection that exists.
async fn refusals(
    db: &Arc<DB>,
    registry: &DbTransactionRegistry,
    context: &RequestContext,
) -> Vec<(String, String)> {
    let mut refusals = Vec::new();
    for if_exists in [IfExists::Refuse, IfExists::KeepSame] {
        let error = db
            .add_collection_with(context, LEDGER, if_exists)
            .await
            .unwrap_err();
        refusals.push((format!("autocommit, {if_exists:?}"), error.to_string()));
        let handle = registry.begin_as(&acting_as(BOB), false).await.unwrap();
        let error = registry
            .add_collection(context, handle.as_str(), LEDGER, if_exists)
            .await
            .unwrap_err();
        refusals.push((
            format!("in a transaction, {if_exists:?}"),
            error.to_string(),
        ));
        registry.discard_as(&acting_as(BOB), &handle).await.unwrap();
    }
    refusals
}

async fn expect_refused(
    db: &Arc<DB>,
    registry: &DbTransactionRegistry,
    context: RequestContext,
    text: &str,
) {
    for (path, refusal) in refusals(db, registry, &context).await {
        assert_eq!(refusal, text, "{path}");
    }
}

const WILDCARD_OWNER: &str =
    "joining an existing collection requires one owner DID, not a wildcard";
const MISSING_OWNER: &str = "joining an existing collection requires the DID of its owner";
const WITHOUT_ACP: &str = "joining an existing collection requires document access control";
const WITHOUT_IDENTITY: &str = "joining an existing collection requires an identity";
const DENIED: &str = "not authorized to perform operation. Permission: patch-collection";

/// A join's own arguments are refused before the node permission, in
/// autocommit as in an explicit transaction: a caller holding neither
/// `create-collection` nor `patch-collection` reads the join's refusal, and
/// the permission's only once the join itself is well formed.
#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_joins_own_arguments_are_refused_before_the_node_permission() {
    workers::block_on(async {
        let (store, db, registry) = node_where_only_alice_adds().await;

        // Bob holds no node permission: each malformed join is still refused
        // as a join, the owner first, then document access control.
        expect_refused(&db, &registry, joining(BOB, "*"), WILDCARD_OWNER).await;
        expect_refused(&db, &registry, joining(BOB, ""), MISSING_OWNER).await;
        expect_refused(&db, &registry, joining(BOB, ALICE), WITHOUT_ACP).await;

        // With document access control only a well-formed join reaches the
        // node permission.
        install_document_acp(&db, store);
        expect_refused(&db, &registry, joining(BOB, ALICE), DENIED).await;
        assert!(!has(&db, "Ledger"));
    })
    .unwrap()
}

/// The order holds whoever asks: a caller with no identity, or one that is
/// no DID or the wildcard, reads the owner's refusal first, then the one for
/// document access control, and its own only third. A bad identity never
/// hides either, and a join that names nobody is never run for anybody else.
#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn a_joins_owner_and_document_acp_are_checked_before_its_identity() {
    workers::block_on(async {
        let (store, db, registry) = node_where_only_alice_adds().await;
        let join_as = |identity: Option<&str>, owner: &str| {
            RequestContext::default()
                .with_identity(identity.map(str::to_owned))
                .with_collection_registration(CollectionRegistration::JoinExisting {
                    expected_owner: owner.to_owned(),
                })
        };
        let callers = [None, Some("not a did"), Some("*")];

        for caller in callers {
            expect_refused(&db, &registry, join_as(caller, ""), MISSING_OWNER).await;
            expect_refused(&db, &registry, join_as(caller, "*"), WILDCARD_OWNER).await;
            for (path, refusal) in refusals(&db, &registry, &join_as(caller, "alice")).await {
                assert!(
                    refusal.starts_with(
                        "joining an existing collection requires the DID of its owner: "
                    ),
                    "{caller:?}, {path}: {refusal}"
                );
            }
            expect_refused(&db, &registry, join_as(caller, ALICE), WITHOUT_ACP).await;
        }

        install_document_acp(&db, store);
        for caller in callers {
            expect_refused(&db, &registry, join_as(caller, ""), MISSING_OWNER).await;
            expect_refused(&db, &registry, join_as(caller, "*"), WILDCARD_OWNER).await;
        }
        expect_refused(&db, &registry, join_as(None, ALICE), WITHOUT_IDENTITY).await;
        for caller in [Some("not a did"), Some("*")] {
            for (path, refusal) in refusals(&db, &registry, &join_as(caller, ALICE)).await {
                assert!(
                    refusal.starts_with("malformed acting identity: "),
                    "{caller:?}, {path}: {refusal}"
                );
            }
        }
        assert!(!has(&db, "Ledger"));
    })
    .unwrap()
}
