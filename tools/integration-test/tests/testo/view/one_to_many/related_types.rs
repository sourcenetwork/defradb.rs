//! Which fields a view's related documents have, by the kind of type they are
//! (`defra.view.related_fields`).

use integration_test::actions::Actions;
use serde_json::json;

use super::related_fields::{answers, refused, run_over, view, VIEWS};

const BOOK: &str = "To Kill a Mockingbird";

/// A live and a materialized view over `query`, with the types `sdl` gives for its name
/// and its `@materialized` directive.
fn views(query: &str, sdl: fn(&str, &str) -> String) -> Vec<Actions> {
    VIEWS
        .into_iter()
        .zip([false, true])
        .map(|(name, kept)| view(query, sdl(name, &format!("@materialized(if: {kept})"))))
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn types_that_point_at_each_other_refuse_a_field_they_do_not_have() {
    run_over(
        views(
            "Author { name books { called: name publisher { name } } }",
            |name, kept| {
                format!(
                    "type {name} {kept} {{ name: String books: [{name}Book] }}\n\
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
            |name, kept| format!("type {name} {kept} {{ name: String books: [Book] }}"),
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
fn a_view_whose_source_names_a_missing_field_still_answers() {
    let inner = view(
        "Author { name books { called: name } }",
        "type Inner @materialized(if: false) { name: String books: [InnerBook] }\n\
         interface InnerBook { called: String }"
            .into(),
    );
    let outer = views("Inner { name books { called pages } }", |name, kept| {
        format!(
            "type {name} {kept} {{ name: String books: [{name}Book] }}\n\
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
            |name, kept| {
                format!(
                    "type {name} {kept} {{ name: String books: [{name}Book] }}\n\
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
