//! Which fields a view's related documents have, by the kind of type they are
//! (`defra.view.related_fields`).

use integration_test::actions::Actions;
use serde_json::json;

use super::related_fields::{answers, refused, run_over, view, MODES, VIEWS};

const BOOK: &str = "To Kill a Mockingbird";

/// The types of a view, from its name and its `@storage` directive.
type ViewSdl = fn(&str, &str) -> String;

/// A view of each storage mode over `query`.
fn views(query: &str, sdl: ViewSdl) -> Vec<Actions> {
    VIEWS
        .into_iter()
        .zip(MODES)
        .map(|(name, mode)| view(query, sdl(name, &format!("@storage(mode: {mode})"))))
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn types_that_point_at_each_other_refuse_a_field_they_do_not_have() {
    run_over(
        views(
            "Author { name books { called: name publisher { name } } }",
            |name, storage| {
                format!(
                    "type {name} {storage} {{ name: String books: [{name}Book] }}\n\
                     interface {name}Book {{ called: String \
                       publisher: {name}Publisher @relation(name: \"{name}_publisher\") }}\n\
                     interface {name}Publisher {{ name: String \
                       flagship: {name}Book @relation(name: \"{name}_flagship\") }}"
                )
            },
        ),
        VIEWS.into_iter().flat_map(|name| {
            [
                answers(
                    name,
                    "books { called publisher { house: name } }",
                    json!({ "books": [{ "called": BOOK, "publisher": { "house": "Lippincott" } }] }),
                ),
                refused(
                    name,
                    "books { nope }",
                    format!("Cannot query field \"nope\" on type \"{name}Book\"."),
                ),
                refused(
                    name,
                    "books { publisher { nope } }",
                    format!("Cannot query field \"nope\" on type \"{name}Publisher\"."),
                ),
                refused(
                    name,
                    "books { _nopeID }",
                    format!("Cannot query field \"_nopeID\" on type \"{name}Book\"."),
                ),
            ]
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_collection_as_related_type_answers_the_names_the_source_gives() {
    run_over(
        views(
            "Author { name books { heading: name pages } }",
            |name, storage| format!("type {name} {storage} {{ name: String books: [Book] }}"),
        ),
        VIEWS.into_iter().flat_map(|name| {
            [
                answers(
                    name,
                    "books { heading long: pages }",
                    json!({ "books": [{ "heading": BOOK, "long": 281 }] }),
                ),
                refused(
                    name,
                    "books { nope }",
                    "Cannot query field \"nope\" on type \"Book\".".into(),
                ),
            ]
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_value_given_under_the_name_of_a_relation_is_answered() {
    run_over(
        views(
            "Author { name books { publisher: name } }",
            |name, storage| format!("type {name} {storage} {{ name: String books: [Book] }}"),
        ),
        VIEWS.into_iter().map(|name| {
            answers(
                name,
                "books { publisher }",
                json!({ "books": [{ "publisher": BOOK }] }),
            )
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_relation_given_the_name_of_another_keeps_its_type() {
    run_over(
        views(
            "Author { name books { publisher: author { name } } }",
            |name, storage| format!("type {name} {storage} {{ name: String books: [Book] }}"),
        ),
        VIEWS.into_iter().flat_map(|name| {
            [
                answers(
                    name,
                    "books { publisher { name } }",
                    json!({ "books": [{ "publisher": { "name": "Harper Lee" } }] }),
                ),
                refused(
                    name,
                    "books { publisher { city } }",
                    "Cannot query field \"city\" on type \"Author\".".into(),
                ),
            ]
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_relation_the_source_renames_refuses_a_field_it_does_not_have() {
    run_over(
        views(
            "Author { name books { heading: name house: publisher { name } } }",
            |name, storage| format!("type {name} {storage} {{ name: String books: [Book] }}"),
        ),
        VIEWS.into_iter().flat_map(|name| {
            let error = || "Cannot query field \"nope\" on type \"Publisher\".".to_string();
            [
                answers(
                    name,
                    "books { heading house { name } }",
                    json!({ "books": [{ "heading": BOOK, "house": { "name": "Lippincott" } }] }),
                ),
                refused(name, "books { house { name nope } }", error()),
                refused(name, "books { house { nope { name } } }", error()),
            ]
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_view_whose_source_names_a_missing_field_still_answers() {
    let inner = view(
        "Author { name books { called: name } }",
        "type Inner @storage(mode: OnDemand) { name: String books: [InnerBook] }\n\
         interface InnerBook { called: String }"
            .into(),
    );
    let outer = views("Inner { name books { called pages } }", |name, storage| {
        format!(
            "type {name} {storage} {{ name: String books: [{name}Book] }}\n\
             interface {name}Book {{ called: String }}"
        )
    });
    run_over(
        std::iter::once(inner).chain(outer),
        VIEWS.into_iter().map(|name| {
            answers(
                name,
                "books { called }",
                json!({ "books": [{ "called": BOOK }] }),
            )
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_related_document_answers_the_typename_its_source_selects() {
    run_over(
        views(
            "Author { name books { called: name __typename } }",
            |name, storage| {
                format!(
                    "type {name} {storage} {{ name: String books: [{name}Book] }}\n\
                     interface {name}Book {{ called: String }}"
                )
            },
        ),
        VIEWS.into_iter().map(|name| {
            answers(
                name,
                "books { called __typename }",
                json!({ "books": [{ "called": BOOK, "__typename": "Book" }] }),
            )
        }),
    );
}
