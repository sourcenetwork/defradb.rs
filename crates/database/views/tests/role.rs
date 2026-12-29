//! The role a node takes for a view when a build starts
//! (`defra.view.sync.view_only.role`): it maintains the view only when it
//! holds every collection the view's query reads.

use schema::{CType, CollectionVersion, FieldDescription, FieldKind, QuerySource, ScalarKind};
use serde_json::Value;
use views::role::{view_role, ViewRole};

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

fn view(source: &str) -> CollectionVersion {
    let mut view = collection("UserView", vec![scalar("name")]);
    view.query = Some(QuerySource::new(stored(source)));
    view
}

fn author() -> CollectionVersion {
    collection("Author", vec![scalar("name"), relation("books", "Book")])
}

fn book() -> CollectionVersion {
    collection("Book", vec![scalar("title")])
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

#[test]
fn a_node_without_the_root_collection_is_view_only() {
    let view = view("Author { name }");
    assert_eq!(view_role(&view, &[]).unwrap(), ViewRole::ViewOnly);
    assert_eq!(view_role(&view, &[book()]).unwrap(), ViewRole::ViewOnly);
    assert_eq!(view_role(&view, &[author()]).unwrap(), ViewRole::Maintains);
}

#[test]
fn a_relation_to_a_collection_not_held_makes_it_view_only() {
    let view = view("Author { name books { title } }");
    assert_eq!(view_role(&view, &[author()]).unwrap(), ViewRole::ViewOnly);
    assert_eq!(
        view_role(&view, &[author(), book()]).unwrap(),
        ViewRole::Maintains
    );
}

/// An aggregate as Go's `request.Select` stores it: its targets name the
/// relation it counts.
fn counting_books() -> Value {
    serde_json::json!({
        "Name": "Author",
        "Fields": [
            {"Name": "name"},
            {"Name": "_count", "Targets": [{"HostName": "books", "Filter": null}]},
        ],
    })
}

#[test]
fn a_filter_or_an_aggregate_through_a_relation_reads_its_collection() {
    let filtered = view(r#"Author(filter: {books: {title: {_eq: "Dune"}}}) { name }"#);
    let mut counting = view("Author { name }");
    counting.query = Some(QuerySource::new(counting_books()));
    for view in [filtered, counting] {
        let source = view.query.as_ref().unwrap().query.to_string();
        assert_eq!(
            view_role(&view, &[author()]).unwrap(),
            ViewRole::ViewOnly,
            "{source}"
        );
        assert_eq!(
            view_role(&view, &[author(), book()]).unwrap(),
            ViewRole::Maintains,
            "{source}"
        );
    }
}

#[test]
fn a_filter_on_own_fields_reads_nothing_else() {
    let view = view(r#"Author(filter: {name: {_eq: "Ada"}}) { name }"#);
    assert_eq!(view_role(&view, &[author()]).unwrap(), ViewRole::Maintains);
}

#[test]
fn a_relations_id_reads_the_other_collection_only_where_it_is_not_stored() {
    let [publisher, book] = publisher_and_book();
    let secondary = view("Book { title _publisherID }");
    assert_eq!(
        view_role(&secondary, std::slice::from_ref(&book)).unwrap(),
        ViewRole::ViewOnly
    );
    assert_eq!(
        view_role(&secondary, &[publisher.clone(), book]).unwrap(),
        ViewRole::Maintains
    );
    let primary = view("Publisher { name _bookID }");
    assert_eq!(
        view_role(&primary, &[publisher]).unwrap(),
        ViewRole::Maintains
    );
}
