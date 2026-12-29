//! Ordered SDL indexes use the ID stored on the primary side of a relation.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, GetCollections, NewNode, Request, Restart,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

fn schema(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn index(id: u32, name: &str, unique: bool, fields: &[(&str, bool)]) -> Value {
    let fields: Vec<_> = fields
        .iter()
        .map(|(field, desc)| m::object(json!({ "Name": field, "Descending": desc })))
        .collect();
    m::object(json!({
        "ID": id, "Name": name, "Unique": unique, "Fields": fields,
    }))
}

// The collection definition includes default-named FK indexes that ListIndexes hides.
fn listed(collection: &str, indexes: Vec<Value>) -> Actions {
    GetCollections {
        collection_name: Some(collection.into()),
        filtered: true,
        expected_data: json!({ "collections": [m::object(json!({ "Indexes": indexes }))] }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn relation_id_lookups_match_a_scan_across_restart() {
    let mut actions = vec![
        NewNode {
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into(),
        schema(
            r#"type Author { name: String }
               type Book @index(fields: ["author"]) { title: String author: Author }
               type Copy { title: String author: Author }
               type Edition {
                   shelf: String @index(includes: [{field: "author", direction: DESC}])
                   title: String
                   author: Author
               }"#,
        ),
    ];
    let books = [("ann", "First"), ("bob", "Second")];
    for (author, title) in books {
        actions.push(
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": author })),
                common: Common {
                    capture: captures([(author, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
        for collection in ["Book", "Copy", "Edition"] {
            let mut doc = json!({ "title": title, "_authorID": m::r(author) });
            if collection == "Edition" {
                doc["shelf"] = json!("shared");
            }
            actions.push(
                AddDoc {
                    collection: collection.into(),
                    doc_map: Some(doc),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    for reopen in [false, true] {
        if reopen {
            actions.push(Restart::default().into());
        }
        actions.push(listed(
            "Book",
            vec![index(
                1,
                "Book__authorID_ASC",
                false,
                &[("_authorID", false)],
            )],
        ));
        actions.push(listed(
            "Edition",
            vec![index(
                1,
                "Edition_shelf_ASC",
                false,
                &[("shelf", false), ("_authorID", true)],
            )],
        ));
        for (author, title) in books {
            let row = json!([{ "title": title, "_authorID": m::r(author) }]);
            actions.push(
                Request {
                    request: Text::concat([
                        Text::from(r#"{ Book(filter: {_authorID: {_eq: ""#),
                        Text::reference(author),
                        Text::from(r#""}}) { title _authorID } Copy(filter: {_authorID: {_eq: ""#),
                        Text::reference(author),
                        Text::from(r#""}}) { title _authorID } Edition(filter: {shelf: {_eq: "shared"}, _authorID: {_eq: ""#),
                        Text::reference(author),
                        Text::from(r#""}}) { title _authorID } }"#),
                    ]),
                    expected_data: json!({ "Book": row, "Copy": row, "Edition": row }),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn self_and_named_relations_list_their_local_keys() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema("type Staff { name: String boss: Self @index } type Team { name: String boss: Team @index }"),
            listed("Staff", vec![index(1, "Staff__bossID_ASC", false, &[("_bossID", false)])]),
            listed("Team", vec![index(1, "Team__bossID_ASC", false, &[("_bossID", false)])]),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn includes_keep_order_directions_and_explicit_keys() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(
                r#"type Book @index(includes: [{field: "author"}, {field: "publisher"}]) {
                    author: Author @index
                        @index(name: "by_publisher", direction: DESC, includes: [
                            {field: "publisher"}, {field: "_authorID", direction: ASC}, {field: "title"}])
                    title: String @index(includes: [{field: "author"}, {field: "title"}, {field: "publisher"}])
                    publisher: Publisher
                }
                type Author { name: String }
                type Publisher { label: String }"#,
            ),
            listed(
                "Book",
                vec![
                    index(1, "Book__authorID_ASC", false, &[("_authorID", false)]),
                    index(
                        2,
                        "by_publisher",
                        false,
                        &[
                            ("_publisherID", true),
                            ("_authorID", false),
                            ("title", true),
                        ],
                    ),
                    index(
                        3,
                        "Book__authorID_ASC_2",
                        false,
                        &[
                            ("_authorID", false),
                            ("title", false),
                            ("_publisherID", false),
                        ],
                    ),
                    index(
                        4,
                        "Book__authorID_ASC_3",
                        false,
                        &[("_authorID", false), ("_publisherID", false)],
                    ),
                ],
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn only_local_keys_cover_one_to_one_indexes() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(
                r#"type User @index(unique: true, includes: [{field: "address"}]) {
                    name: String address: Address @primary books: [Book] @index
                }
                type Address { street: String user: User @index }
                type Book { title: String author: User }
                type Profile @index(includes: [{field: "name"}, {field: "avatar"}]) {
                    name: String avatar: Avatar @primary
                }
                type Avatar { link: String profile: Profile }"#,
            ),
            listed(
                "User",
                vec![
                    index(1, "User_books_ASC", false, &[("books", false)]),
                    index(2, "User__addressID_ASC", true, &[("_addressID", false)]),
                ],
            ),
            listed(
                "Address",
                vec![index(1, "Address_user_ASC", false, &[("user", false)])],
            ),
            listed(
                "Profile",
                vec![
                    index(
                        1,
                        "Profile_name_ASC",
                        false,
                        &[("name", false), ("_avatarID", false)],
                    ),
                    index(2, "Profile__avatarID_ASC", true, &[("_avatarID", false)]),
                ],
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn a_composite_key_cannot_share_a_one_to_one_address() {
    let mut actions = vec![
        NewNode {
            database_dir: Some(String::new()),
            ..Default::default()
        }
        .into(),
        schema(
            r#"type User @index(unique: true, includes: [{field: "address"}, {field: "name"}]) {
                  name: String address: Address @primary
               }
               type Address { street: String user: User }"#,
        ),
        AddDoc {
            collection: "Address".into(),
            doc_map: Some(json!({"street": "Main"})),
            common: Common {
                capture: captures([("home", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "John", "_addressID": m::r("home")})),
            ..Default::default()
        }
        .into(),
    ];
    for (restart, candidate) in [
        (false, json!({"name": "Jane", "_addressID": m::r("home")})),
        (true, json!({"_addressID": m::r("home")})),
    ] {
        if restart {
            actions.push(Restart::default().into());
        }
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(candidate),
                expected_error: Some(
                    "can not index a doc's field(s) that violates unique index".into(),
                ),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            Request {
                request: "{ Address { user { name } } User { name _addressID } }".into(),
                expected_data: json!({
                    "Address": [{"user": {"name": "John"}}],
                    "User": [{"name": "John", "_addressID": m::r("home")}]
                }),
                ..Default::default()
            }
            .into(),
        );
    }
    run(integration_test::scenario_id!(), actions);
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn a_composite_key_allows_siblings_on_the_many_side() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(
                r#"type Book @index(unique: true, includes: [{field: "author"}, {field: "title"}]) {
                    title: String author: Author
                }
                type Author { name: String books: [Book] }"#,
            ),
            listed(
                "Book",
                vec![index(
                    1,
                    "Book__authorID_ASC",
                    true,
                    &[("_authorID", false), ("title", false)],
                )],
            ),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "Ada"})),
                common: Common {
                    capture: captures([("ada", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title": "A", "_authorID": m::r("ada")})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title": "B", "_authorID": m::r("ada")})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Author { books(order: {title: ASC}) { title } } }".into(),
                expected_data: json!({"Author": [{"books": [{"title": "A"}, {"title": "B"}]}]}),
                ..Default::default()
            }
            .into(),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn a_non_unique_leading_relation_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![AddCollection {
            sdl: r#"type User @index(includes: [{field: "address"}]) { name: String address: Address @primary }
                    type Address { street: String user: User }"#.into(),
            expected_error: Some("one-to-one relation must have a unique index".into()),
            ..Default::default()
        }.into()],
    );
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn a_later_field_can_be_absent_from_the_document() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(r#"type Book { title: String @index(includes: [{field: "year"}]) year: Int }"#),
            listed(
                "Book",
                vec![index(
                    1,
                    "Book_title_ASC",
                    false,
                    &[("title", false), ("year", false)],
                )],
            ),
            Request {
                request: r#"mutation { add_Book(input: {title: "A"}) { title year } }"#.into(),
                expected_data: json!({"add_Book": [{"title": "A", "year": null}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"{ Book(filter: {title: {_eq: "A"}, year: {_eq: null}}) { title year } }"#
                        .into(),
                expected_data: json!({"Book": [{"title": "A", "year": null}]}),
                ..Default::default()
            }
            .into(),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.index.definition.sdl-relation")]
fn unknown_included_fields_are_refused() {
    run(
        integration_test::scenario_id!(),
        vec![AddCollection {
            sdl: r#"type Book { title: String @index(includes: [{field: "author"}, {field: "missing"}]) author: Author }
                    type Author { name: String }"#.into(),
            expected_error: Some("@index on type Book references unknown field 'missing'".into()),
            ..Default::default()
        }.into()],
    );
}
