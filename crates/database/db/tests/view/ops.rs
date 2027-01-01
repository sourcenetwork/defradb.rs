//! Which views a refresh touches, and which it refuses.
//!
//! The selector precedence itself is `schema::CollectionSelector`; these are the
//! refresh-specific rules layered on top of it.

use db::is_refreshable_view;
use db::CollectionSelector;
use schema::CollectionVersion;
use schema::QuerySource;
use std::sync::Arc;

/// The collection the views read.
const ORDERS_SDL: &str = "type Orders { total: Int }";

fn orders() -> CollectionVersion {
    query::parse_sdl(ORDERS_SDL).unwrap().remove(0)
}

/// A materialized view named `name` over `Orders`, built as `AddView` builds
/// one: its SDL, then the query it reads.
fn materialized(name: &str) -> CollectionVersion {
    let mut view = query::parse_sdl(&format!("type {name} {{ total: Int }}"))
        .unwrap()
        .remove(0);
    let select = query::parse_query_with_limits(
        "query { Orders { total } }",
        None,
        query::QueryLimits::default(),
    )
    .unwrap()
    .remove(0);
    view.query = Some(QuerySource::new(query::select_to_go_json(&select)));
    view
}

async fn open() -> Arc<db::DB> {
    Arc::new(
        db::DB::open(storage::RegolithStore::in_memory().unwrap())
            .await
            .expect("open"),
    )
}

/// A database holding `Orders` and the materialized view `name` over it.
async fn with_view(name: &str) -> Arc<db::DB> {
    let db = open().await;
    db.add_collection(&defra_core::RequestContext::ambient(), ORDERS_SDL)
        .await
        .expect("store the source");
    db.create_view_collections_as(
        &defra_core::RequestContext::ambient(),
        vec![materialized(name)],
        None,
        None,
    )
    .await
    .expect("store view");
    db
}

/// Eligibility is separate from selection: a version has to be a materialized,
/// queryable view before any selector is consulted.
#[test]
fn only_materialized_views_are_refreshable() {
    assert!(is_refreshable_view(&materialized("OrdersView")));
    assert!(
        !is_refreshable_view(&orders()),
        "a plain collection is not a view"
    );

    let mut unmaterialized = materialized("OrdersView");
    unmaterialized.view_storage = schema::ViewStorage::OnDemand;
    assert!(
        !is_refreshable_view(&unmaterialized),
        "an unmaterialized view has no cache to rebuild"
    );
}

/// Rust excludes embedded-only views where Go does not. That difference is
/// deliberate, because an embedded-only view cannot be queried, so this pins it
/// rather than leaving it to be read as an oversight.
#[test]
fn an_embedded_only_view_is_never_refreshed() {
    let mut embedded = materialized("OrdersView");
    embedded.is_embedded_only = true;
    assert!(!is_refreshable_view(&embedded));

    assert!(
        CollectionSelector::with_names(vec!["OrdersView".to_string()]).selects(&embedded),
        "the selector still matches it; eligibility is what excludes it"
    );
}

/// A selector that matches nothing is a caller mistake, not an empty refresh.
///
/// Go looks a version up directly and propagates not-found
/// (`internal/db/collection.go:211`), so a typo must not read as success. The
/// filter alone returned `Ok(())` over an empty list.
#[test]
fn an_unknown_version_id_is_an_error_not_a_silent_success() {
    workers::block_on(async {
        let db = open().await;

        let error = db
            .refresh_views(CollectionSelector {
                version_id: Some("bae-does-not-exist".to_string()),
                ..CollectionSelector::all()
            })
            .await
            .expect_err("an unknown version must be reported");

        assert!(
            error.to_string().contains("bae-does-not-exist"),
            "the error must name the version: {error}"
        );
    })
    .unwrap()
}

#[test]
fn a_name_precedes_an_unknown_version_id() {
    workers::block_on(async {
        let db = with_view("OrdersView").await;

        db.refresh_views(CollectionSelector {
            names: Some(vec!["OrdersView".to_string()]),
            version_id: Some("bae-does-not-exist".to_string()),
            ..CollectionSelector::all()
        })
        .await
        .expect("the version id only filters the active name candidate");
    })
    .unwrap()
}

#[test]
fn an_unknown_collection_id_is_an_error() {
    workers::block_on(async {
        let db = open().await;

        let error = db
            .refresh_views(CollectionSelector {
                collection_id: Some("no-such-collection".to_string()),
                ..CollectionSelector::all()
            })
            .await
            .expect_err("an unknown collection must be reported");

        assert!(error.to_string().contains("no-such-collection"), "{error}");
    })
    .unwrap()
}

#[test]
fn get_inactive_is_allowed_when_no_inactive_view_is_selected() {
    workers::block_on(async {
        let db = open().await;

        db.refresh_views(CollectionSelector {
            get_inactive: true,
            ..CollectionSelector::all()
        })
        .await
        .expect("including inactive candidates must not fail an active-only selection");
    })
    .unwrap()
}

/// Refusing beats corrupting. A build resolves the view's active definition
/// when it starts (`DB::run_view_builds`), so refreshing an inactive version
/// would rebuild the view from another definition than the one asked for.
#[test]
fn refreshing_a_selected_inactive_view_is_refused() {
    workers::block_on(async {
        // A patch makes a second version active and leaves the first inactive.
        let db = std::sync::Arc::new(with_view("InactiveView").await);
        db.patch_collection(
            &defra_core::RequestContext::default(),
            r#"[{"op":"add","path":"/InactiveView/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None,
        )
        .await
        .expect("patch the view");

        let error = db
            .refresh_views(CollectionSelector {
                get_inactive: true,
                ..CollectionSelector::all()
            })
            .await
            .expect_err("inactive selection must be refused, not silently wrong");

        assert!(
            error.to_string().contains("not supported"),
            "the refusal must say why: {error}"
        );
    })
    .unwrap()
}

#[test]
fn refresh_registration_failure_preserves_previous_action() {
    workers::block_on(async {
        let db = with_view("FirstView").await;
        let context = defra_core::RequestContext::ambient();
        db.create_view_collections_as(&context, vec![materialized("SecondView")], None, None)
            .await
            .unwrap();
        let ids: Vec<_> = db
            .get_collections_as(&context, &CollectionSelector::all())
            .await
            .unwrap()
            .into_iter()
            .filter(is_refreshable_view)
            .map(|view| view.collection_id)
            .collect();
        assert_eq!(ids.len(), 2);

        // Try both claim orders so one refresh reaches the held claim second.
        let refresh = db::Action::REFRESH_DATASTORE;
        for (previous, busy) in [(&ids[0], &ids[1]), (&ids[1], &ids[0])] {
            let action = db.register_action(previous, refresh).await.unwrap();
            db.fail_action(action, "previous error").await.unwrap();
            let held = db.register_action(busy, refresh).await.unwrap();

            let error = db
                .refresh_views(CollectionSelector::all())
                .await
                .unwrap_err();
            assert!(matches!(error, db::Error::ActionInProgress { .. }));
            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 2);
            let record = actions
                .iter()
                .find(|action| &action.collection_id == previous)
                .unwrap();
            assert_eq!(record.status, db::ActionStatus::ERRORED);
            assert_eq!(record.reason, "previous error");
            db.complete_action(held).await.unwrap();
        }
    })
    .unwrap();
}

/// Deactivation forgets the transaction's cached collection under the name
/// the store registers it by, which a placeholder rename can leave different
/// from the definition's own name.
#[test]
fn deactivating_a_renamed_view_forgets_the_cached_collection_under_its_registered_name() {
    use query::txn::TransactionRegistry;

    workers::block_on(async {
        let db = with_view("Rollup").await;
        let context = defra_core::RequestContext::ambient();
        db.patch_collection(
            &context,
            r#"[{"op":"replace","path":"/Rollup/IsPlaceholder","value":true}]"#,
            None,
        )
        .await
        .unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"replace","path":"/Rollup/Name","value":"Shifted"},{"op":"replace","path":"/Rollup/IsPlaceholder","value":false}]"#,
            None,
        )
        .await
        .unwrap();
        let view = db
            .get_collection("Rollup")
            .unwrap()
            .expect("the registered name answers");
        assert_eq!(view.name(), "Shifted");

        let registry = db::DbTransactionRegistry::new(db.clone());
        let handle = registry.begin_as(&context, false).await.unwrap();
        registry
            .indexes_in_txn(&context, handle.as_str(), "Rollup")
            .await
            .unwrap();
        registry
            .set_collection_active_in_txn_as(
                &context,
                handle.as_str(),
                view.version_id(),
                false,
            )
            .await
            .unwrap();
        let listed = registry
            .indexes_in_txn(&context, handle.as_str(), "Rollup")
            .await;
        assert!(
            matches!(&listed, Err(db::Error::CollectionNotFound(name)) if name == "Rollup"),
            "the deactivated view still answers from the transaction cache: {listed:?}"
        );
        registry.discard(&handle).await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions.refusal")]
fn a_refused_inactive_selection_keeps_the_previous_action_record() {
    workers::block_on(async {
        let db = with_view("InactiveView").await;
        let context = defra_core::RequestContext::ambient();
        db.patch_collection(&context,
            r#"[{"op":"add","path":"/InactiveView/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None).await.unwrap();
        let view = db.get_collection("InactiveView").unwrap().unwrap();
        let action = db.register_action(&view.schema().collection_id, db::Action::REFRESH_DATASTORE).await.unwrap();
        db.fail_action(action, "previous error").await.unwrap();
        let before = db.list_actions().await.unwrap();
        let error = db.refresh_views(CollectionSelector { get_inactive: true, ..CollectionSelector::all() }).await.unwrap_err();
        assert!(error.to_string().contains("refreshing inactive collection version"), "{error}");
        assert_eq!(db.list_actions().await.unwrap(), before);
    }).unwrap();
}

/// A view's collection is created with the vector index checks a collection's
/// is, by whoever creates it: `AddView` runs them first, and a caller that
/// creates the view collections itself reaches the same refusal.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_view_collection_with_an_index_one_insert_outgrows_is_refused_whoever_creates_it() {
    workers::block_on(async {
        let db = open().await;
        let context = defra_core::RequestContext::ambient();
        db.add_collection(&context, ORDERS_SDL).await.unwrap();
        let mut view = materialized("Embedded");
        let mut sdl = query::parse_sdl(
            r#"type Embedded {
                total: Int
                embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 1536, diskann: {metric: COSINE, R: 1024, m: 768}})
            }"#,
        )
        .unwrap()
        .remove(0);
        sdl.query = view.query.take();
        let error = db
            .create_view_collections_as(&context, vec![sdl], None, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("lower R or m"), "{error}");
        assert!(db.get_collection("Embedded").unwrap().is_none());
    })
    .unwrap();
}

/// The batch switches together or not at all, so the view whose own build was
/// fine must not stay marked as building once another one's failed: nothing
/// runs that build any more, and the node would never start another by itself.
#[test]
#[mantra_macros::req_test("defra.view.generation.failed_build")]
fn a_failed_build_leaves_no_view_of_its_batch_building() {
    workers::block_on(async {
        let db = with_view("OrdersView").await;
        // The node holds the view's source, so it builds the view itself, and
        // only the build reads the query's fields.
        let mut broken = materialized("BrokenView");
        broken.query = Some(QuerySource::new(serde_json::json!({ "Name": "Orders" })));
        db.create_view_collections_as(
            &defra_core::RequestContext::ambient(),
            vec![broken],
            None,
            None,
        )
        .await
        .expect("store the broken view");

        let error = db
            .refresh_views(CollectionSelector::all())
            .await
            .expect_err("a view whose query has no fields cannot be built");
        assert!(error.to_string().contains("missing 'Fields'"), "{error}");

        let txn = db.new_txn(true).await.unwrap();
        for name in ["OrdersView", "BrokenView"] {
            let view = db.get_collection(name).unwrap().unwrap();
            let record =
                views::generation::read_record(&txn.headstore().unwrap(), view.resolved_root_id())
                    .await
                    .unwrap();
            assert_eq!(record.building, None, "{name} is left building");
            assert_eq!(record.serving, None, "{name} switched without its batch");
        }
    })
    .unwrap()
}

/// Every name in a view's source query is a GraphQL name, however the query
/// arrives: a patch that replaces it with one that names otherwise is refused
/// whole, and the view keeps the query it had.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_patch_gives_a_view_a_source_query_of_names_only() {
    workers::block_on(async {
        let db = with_view("Totals").await;
        let context = defra_core::RequestContext::ambient();
        let before = db
            .get_collection("Totals")
            .unwrap()
            .unwrap()
            .schema()
            .query
            .clone();
        let replace = |inner: serde_json::Value| {
            serde_json::json!([{
                "op": "replace",
                "path": "/Totals/Query/Query",
                "value": {
                    "Name": "Orders",
                    "Fields": [
                        {"Name": "total", "Alias": null},
                        {"Name": "lines", "Alias": null, "Fields": [inner]},
                    ],
                },
            }])
            .to_string()
        };

        for bad in ["x } other: Orders { total", "a b", ""] {
            let error = db
                .patch_collection(
                    &context,
                    &replace(serde_json::json!({"Name": "total", "Alias": bad})),
                    None,
                )
                .await
                .expect_err(bad);
            assert!(
                error.to_string().contains(&schema::name_refusal(bad)),
                "{bad:?}: {error}"
            );
            assert_eq!(
                db.get_collection("Totals").unwrap().unwrap().schema().query,
                before
            );
        }
        let nested = serde_json::json!({"Name": "total", "Alias": "amount"});
        db.patch_collection(&context, &replace(nested), None)
            .await
            .unwrap();
        assert_ne!(
            db.get_collection("Totals").unwrap().unwrap().schema().query,
            before
        );
    })
    .unwrap();
}

/// A patch that changes only what an in-place update may change (here, that
/// the view is active) is stored under the version it patches, and its source
/// query holds names only, as one a patch stores as a new version does.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_patch_that_updates_a_view_in_place_gives_it_a_source_query_of_names_only() {
    workers::block_on(async {
        let db = with_view("Totals").await;
        let context = defra_core::RequestContext::ambient();
        let before = db.get_collection("Totals").unwrap().unwrap();
        let patch = |alias: &str| {
            serde_json::json!([
                {
                    "op": "replace",
                    "path": "/Totals/Query/Query",
                    "value": {
                        "Name": "Orders",
                        "Fields": [{"Name": "total", "Alias": alias}],
                    },
                },
                {"op": "replace", "path": "/Totals/IsActive", "value": true},
            ])
            .to_string()
        };

        for bad in ["x } other: Orders { total", "a b", ""] {
            let error = db
                .patch_collection(&context, &patch(bad), None)
                .await
                .expect_err(bad);
            assert!(
                error.to_string().contains(&schema::name_refusal(bad)),
                "{bad:?}: {error}"
            );
            assert_eq!(
                db.get_collection("Totals").unwrap().unwrap().schema().query,
                before.schema().query,
                "{bad:?}"
            );
        }
        db.patch_collection(&context, &patch("amount"), None)
            .await
            .unwrap();
        let after = db.get_collection("Totals").unwrap().unwrap();
        assert_eq!(
            after.schema().version_id,
            before.schema().version_id,
            "it was updated in place"
        );
        assert_ne!(after.schema().query, before.schema().query);
    })
    .unwrap();
}

/// A version a patch adds under an ID a stored block has is stored as given,
/// so its names are checked as those of any version are.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_version_added_to_a_collection_is_stored_under_names_only() {
    workers::block_on(async {
        let db = with_view("Totals").await;
        let context = defra_core::RequestContext::ambient();
        let view = db
            .get_collection("Totals")
            .unwrap()
            .unwrap()
            .schema()
            .clone();
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[view.version_id.parse().unwrap()],
        )
        .unwrap();
        let txn = db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();

        let bad = "x } other: Orders { total";
        let hostile_query = |alias: &str| {
            let mut added = view.clone();
            added.query = Some(QuerySource::new(serde_json::json!({
                "Name": "Orders",
                "Fields": [{"Name": "total", "Alias": alias}],
            })));
            added
        };
        let hostile_name = |name: &str| {
            let mut added = view.clone();
            added.name = name.to_string();
            added
        };
        let hostile_field = |name: &str| {
            let mut added = view.clone();
            added.fields.push(schema::FieldDescription::new(
                "bafyfield",
                name,
                schema::FieldKind::Scalar(schema::ScalarKind::Int),
                schema::CType::LwwRegister,
            ));
            added
        };
        for mut added in [hostile_query(bad), hostile_name(bad), hostile_field(bad)] {
            added.version_id = block.cid.to_string();
            // The version it adds to is deactivated in the same patch, so the
            // added one is the collection's active version.
            let patch = serde_json::json!([
                {"op": "replace", "path": "/Totals/IsActive", "value": false},
                {
                    "op": "add",
                    "path": format!("/{}", block.cid),
                    "value": serde_json::to_value(&added).unwrap(),
                },
            ])
            .to_string();
            let error = db
                .patch_collection(&context, &patch, None)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains(&schema::name_refusal(bad)),
                "{error}"
            );
            assert_eq!(
                db.get_collection("Totals")
                    .unwrap()
                    .unwrap()
                    .schema()
                    .version_id,
                view.version_id,
                "nothing was stored"
            );
        }
    })
    .unwrap();
}
