//! Which views sync (`defra.view.sync.eligibility`): the first cause, in the
//! order policy, scope, `OnDemand`, truncate, decided from the definitions
//! this node holds (`ViewEligibilityRule`).

use futures::executor::block_on;
use lens::UnsupportedTransformStore;
use schema::{
    CType, CollectionSetDescription, CollectionVersion, FieldDescription, FieldKind,
    PolicyDescription, QuerySource, ScalarKind, ViewStorage,
};
use serde_json::{json, Value};
use views::eligibility::{
    definition_refusal, view_sync_eligibility, SyncRefusal, SyncStatus, SyncWatch,
};
use views::grouping::ViewScope;

fn stored(source: &str) -> Value {
    let wrapped = format!("query {{ {source} }}");
    let select = query::parse_query_with_limits(&wrapped, None, query::QueryLimits::default())
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let bytes = schema::query_select_json_bytes(&query::select_to_go_json(&select)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn scalar(name: &str) -> FieldDescription {
    FieldDescription::new(
        name,
        name,
        FieldKind::Scalar(ScalarKind::NillableString),
        CType::LwwRegister,
    )
}

fn relation(name: &str, target: &str) -> FieldDescription {
    FieldDescription::new(
        name,
        name,
        FieldKind::Relation {
            collection_id: format!("id-{target}"),
            is_array: true,
        },
        CType::None,
    )
}

fn collection(name: &str, fields: Vec<FieldDescription>) -> CollectionVersion {
    CollectionVersion::new(name, format!("v-{name}"), format!("id-{name}"), fields)
}

fn with_policy(mut collection: CollectionVersion) -> CollectionVersion {
    collection.policy = Some(PolicyDescription {
        id: "policy".into(),
        resource_name: "users".into(),
    });
    collection
}

fn view(name: &str, source: &str) -> CollectionVersion {
    let mut view = collection(name, vec![scalar("name")]);
    view.query = Some(QuerySource::new(stored(source)));
    view
}

fn user() -> CollectionVersion {
    collection("User", vec![scalar("name")])
}

fn author() -> CollectionVersion {
    collection("Author", vec![scalar("name"), relation("books", "Book")])
}

fn book() -> CollectionVersion {
    collection("Book", vec![scalar("title"), relation("author", "Author")])
}

fn one_to_one(name: &str, target: &str, is_primary: bool) -> FieldDescription {
    let field = FieldDescription::new(
        name,
        name,
        FieldKind::Relation {
            collection_id: format!("id-{target}"),
            is_array: false,
        },
        CType::None,
    );
    if is_primary {
        field.as_primary()
    } else {
        field
    }
}

/// `Publisher { book: Book @primary }` and its `Book`: the publisher stores
/// the link.
fn publisher_and_book() -> [CollectionVersion; 2] {
    [
        collection(
            "Publisher",
            vec![scalar("name"), one_to_one("book", "Book", true)],
        ),
        collection(
            "Book",
            vec![scalar("title"), one_to_one("publisher", "Publisher", false)],
        ),
    ]
}

fn refusal(
    view: &CollectionVersion,
    held: &[CollectionVersion],
    truncated: bool,
) -> Option<SyncRefusal> {
    block_on(view_sync_eligibility(
        view,
        held,
        &UnsupportedTransformStore,
        truncated,
    ))
    .unwrap()
}

fn text(view: &CollectionVersion, held: &[CollectionVersion], truncated: bool) -> String {
    refusal(view, held, truncated)
        .map(|refusal| refusal.to_string())
        .unwrap_or_default()
}

#[test]
fn a_single_view_over_public_sources_syncs() {
    let view = view("UserView", "User { name }");
    assert_eq!(refusal(&view, &[user()], false), None);
    assert_eq!(
        SyncStatus::of(None),
        SyncStatus {
            eligible: true,
            reason: String::new()
        }
    );
}

#[test]
fn a_source_under_a_policy_refuses_with_the_requirements_text() {
    let view = view("UserView", "User { name }");
    assert_eq!(
        text(&view, &[with_policy(user())], false),
        "view UserView cannot be synced yet: it reads User, which has a policy; syncing views \
         over sources under a policy needs #3856"
    );
}

#[test]
fn the_policy_comes_before_scope_storage_and_truncate() {
    let mut view = view("UserView", "Book { title author { name } }");
    view.view_storage = ViewStorage::OnDemand;
    let held = [with_policy(author()), with_policy(book())];
    assert_eq!(
        refusal(&view, &held, true),
        Some(SyncRefusal::Policy {
            view: "UserView".into(),
            collection: "Author".into(),
        })
    );
}

#[test]
fn a_source_reached_by_a_relation_filter_or_aggregate_is_read() {
    let held = [author(), with_policy(book())];
    for source in [
        "Author { name books { title } }",
        r#"Author(filter: {books: {title: {_eq: "x"}}}) { name }"#,
        "Author { name COUNT(books: {}) }",
    ] {
        let refusal = refusal(&view("UserView", source), &held, false);
        assert!(
            matches!(&refusal, Some(SyncRefusal::Policy { collection, .. }) if collection == "Book"),
            "{source}: {refusal:?}"
        );
    }
}

/// A relation may be named with a leading underscore, as an operator is.
#[test]
fn a_filter_on_a_relation_named_like_an_operator_reads_its_collection() {
    let author = collection("Author", vec![scalar("name"), relation("_books", "Book")]);
    let held = [author, with_policy(book())];
    for filter in [
        r#"{_books: {title: {_eq: "x"}}}"#,
        r#"{_or: [{name: {_eq: "a"}}, {_books: {title: {_eq: "x"}}}]}"#,
    ] {
        let source = format!("Author(filter: {filter}) {{ name }}");
        let refusal = refusal(&view("UserView", &source), &held, false);
        assert!(
            matches!(&refusal, Some(SyncRefusal::Policy { collection, .. }) if collection == "Book"),
            "{source}: {refusal:?}"
        );
    }
}

/// The ID of a relation the document does not store is read from the related
/// document, so its collection is a source.
#[test]
fn a_source_reached_by_a_secondary_relations_id_is_read() {
    let [publisher, book] = publisher_and_book();
    let held = [with_policy(publisher), book];
    for source in [
        "Book { title _publisherID }",
        r#"Book(filter: {_publisherID: {_eq: "x"}}) { title }"#,
        r#"Book(filter: {_not: {_publisherID: {_eq: null}}}) { title }"#,
    ] {
        let refusal = refusal(&view("BookView", source), &held, false);
        assert!(
            matches!(&refusal, Some(SyncRefusal::Policy { collection, .. }) if collection == "Publisher"),
            "{source}: {refusal:?}"
        );
    }
}

/// A foreign key is the document's own field, so the collection it points at
/// is no source. The view is still refused, for its scope: the query does not
/// say which side stores the link.
/// Collections defined together name each other by their place in the set.
#[test]
fn a_source_reached_within_a_collection_set_is_read() {
    let placed = |mut member: CollectionVersion, place: i32| {
        member.collection_set = Some(CollectionSetDescription {
            collection_set_id: "set".into(),
            relative_id: place,
        });
        member
    };
    let mut books = relation("books", "Book");
    books.kind = FieldKind::SelfRef {
        relative_id: "1".into(),
        is_array: true,
    };
    let held = [
        placed(collection("Author", vec![scalar("name"), books]), 0),
        placed(with_policy(collection("Book", vec![scalar("title")])), 1),
    ];
    let view = view("UserView", "Author { name books { title } }");
    let refusal = refusal(&view, &held, false);
    assert!(
        matches!(&refusal, Some(SyncRefusal::Policy { collection, .. }) if collection == "Book"),
        "{refusal:?}"
    );
}

#[test]
fn a_foreign_key_reads_only_its_own_document() {
    let [publisher, book] = publisher_and_book();
    assert_eq!(
        refusal(
            &view("PublisherView", "Publisher { name _bookID }"),
            &[publisher, with_policy(book)],
            false
        ),
        Some(SyncRefusal::Scope {
            view: "PublisherView".into(),
            scope: ViewScope::Root,
        })
    );
}

#[test]
fn a_source_of_a_source_view_is_read() {
    let inner = view("Inner", "User { name }");
    let outer = view("Outer", "Inner { name }");
    assert!(matches!(
        refusal(&outer, &[with_policy(user()), inner], false),
        Some(SyncRefusal::Policy { collection, .. }) if collection == "User"
    ));
}

#[test]
fn a_source_this_node_does_not_hold_has_no_policy_here() {
    let view = view("UserView", "User { name }");
    assert_eq!(refusal(&view, &[], false), None);
}

#[test]
fn a_view_that_is_not_single_is_refused_for_its_scope() {
    let view = view("UserView", "Author { name books { title } }");
    assert_eq!(
        text(&view, &[author(), book()], false),
        "view UserView cannot be synced yet: its outputs are grouped by their root document; \
         only views whose every output comes from one source document sync so far (#3647)"
    );
}

#[test]
fn every_scope_names_its_grouping() {
    let cases = [
        (ViewScope::All, "computed together (All scope)"),
        (ViewScope::LensFn, "grouped by its lens's group export"),
        (ViewScope::GroupBy, "grouped by their groupBy values"),
        (
            ViewScope::HostTuple { hosts: 2 },
            "grouped by the documents their aggregates hang off",
        ),
        (
            ViewScope::Host,
            "grouped by the document their aggregate hangs off",
        ),
        (ViewScope::Root, "grouped by their root document"),
    ];
    for (scope, grouping) in cases {
        let refusal = SyncRefusal::Scope {
            view: "V".into(),
            scope,
        };
        assert_eq!(
            refusal.to_string(),
            format!(
                "view V cannot be synced yet: its outputs are {grouping}; only views whose \
                 every output comes from one source document sync so far (#3647)"
            )
        );
    }
}

#[test]
fn an_on_demand_view_comes_before_a_truncate() {
    let mut view = view("UserView", "User { name }");
    view.view_storage = ViewStorage::OnDemand;
    assert_eq!(
        text(&view, &[user()], true),
        "view UserView does not sync: its ViewStorage is OnDemand; set it to Materialized, with \
         @storage(mode: Materialized) or a patch"
    );
}

#[test]
fn a_truncated_view_does_not_sync_but_is_added() {
    let view = view("UserView", "User { name }");
    let refusal = refusal(&view, &[user()], true).unwrap();
    assert_eq!(
        refusal.to_string(),
        "view UserView is truncated; it syncs again once a refresh or an activation completes"
    );
    assert!(!refusal.refuses_add());
    assert_eq!(
        serde_json::to_value(SyncStatus::of(Some(&refusal))).unwrap(),
        json!({"Eligible": false, "Reason": refusal.to_string()})
    );
}

#[test]
fn a_view_becoming_ineligible_is_logged_once() {
    let watch = SyncWatch::default();
    let policy = SyncRefusal::Policy {
        view: "UserView".into(),
        collection: "User".into(),
    };
    assert!(watch.observe(vec![("v".into(), None)]).is_empty());
    assert!(watch.observe(vec![("v".into(), None)]).is_empty());
    assert_eq!(
        watch.observe(vec![("v".into(), Some(policy.clone()))]),
        vec![policy.clone()]
    );
    assert!(watch
        .observe(vec![("v".into(), Some(policy.clone()))])
        .is_empty());
    assert!(watch.observe(vec![("v".into(), None)]).is_empty());
    assert!(watch
        .observe(vec![("w".into(), Some(policy.clone()))])
        .is_empty());
}

#[test]
fn the_first_look_logs_nothing() {
    let watch = SyncWatch::default();
    let scope = SyncRefusal::Scope {
        view: "UserView".into(),
        scope: ViewScope::Root,
    };
    assert!(watch.observe(vec![("v".into(), Some(scope))]).is_empty());
}

#[test]
fn a_view_over_another_view_is_refused_after_its_scope_and_before_its_storage() {
    let inner = view("UserView", "User { name }");
    let mut outer = view("OuterView", "UserView { name }");
    let held = [user(), inner.clone()];
    let expected = "view OuterView does not sync: it reads the view UserView";
    assert_eq!(text(&outer, &held, true), expected);
    outer.view_storage = ViewStorage::OnDemand;
    assert_eq!(text(&outer, &held, false), expected);
    assert_eq!(
        text(&outer, &[with_policy(user()), inner.clone()], false),
        "view OuterView cannot be synced yet: it reads User, which has a policy; syncing views \
         over sources under a policy needs #3856"
    );
    assert_eq!(refusal(&inner, &held, false), None);

    let first = view("OuterView", "UserView(limit: 1) { name }");
    assert!(matches!(
        refusal(&first, &held, false),
        Some(SyncRefusal::Scope {
            scope: ViewScope::All,
            ..
        })
    ));
}

#[test]
fn a_view_over_a_view_this_node_does_not_hold_is_not_refused() {
    let outer = view("OuterView", "UserView { name }");
    assert_eq!(refusal(&outer, std::slice::from_ref(&outer), false), None);
}

#[test]
fn a_generation_is_refused_by_its_own_definitions_scope() {
    let single = view("UserView", "User { name }");
    let rooted = view("UserView", "Author { name books { title } }");
    assert_eq!(
        block_on(definition_refusal(&single, &[], &UnsupportedTransformStore)).unwrap(),
        None
    );
    assert_eq!(
        block_on(definition_refusal(&rooted, &[], &UnsupportedTransformStore)).unwrap(),
        Some(SyncRefusal::Scope {
            view: "UserView".into(),
            scope: ViewScope::Root,
        })
    );
}

/// A build abandoned by a storage patch says so; one fenced while the view
/// is stored as before was abandoned by an activation, even of its own
/// definition.
#[test]
fn an_abandoned_build_names_the_storage_only_when_it_changed() {
    let mut view = view("UserView", "User { name }");
    let version = view.version_id.clone();
    view.view_storage = ViewStorage::Dagless;
    let why = |built: &str, storage| views::abandoned_since(&view, built, storage).to_string();
    let changed = "the view's storage was changed to Dagless";
    assert!(why(&version, ViewStorage::Materialized).ends_with(changed));
    let activated = format!("definition {version} was activated");
    assert!(why(&version, ViewStorage::Dagless).ends_with(&activated));
    assert!(why("another", ViewStorage::Materialized).ends_with(&activated));
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn local_views_and_local_sources_refuse_sync() {
    for local_view in [true, false] {
        let mut users = user();
        users.is_local = !local_view;
        let mut names = view("Names", "User { name }");
        names.is_local = local_view;
        let refusal = block_on(definition_refusal(
            &names,
            &[users],
            &UnsupportedTransformStore,
        ))
        .unwrap();
        assert_eq!(
            refusal,
            Some(SyncRefusal::Local {
                collection: if local_view { "Names" } else { "User" }.into(),
            })
        );
    }
}
