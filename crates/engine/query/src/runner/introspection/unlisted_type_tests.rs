//! A relation field whose type the node does not list is left out of the
//! schema, and the schema of every collection still builds.

use std::sync::Arc;

use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};
use serde_json::Value;

use super::execute_introspection;

const SHAPE: &str = r#"{
    view: __type(name: "UserView") { fields { name args { name } } }
    filter: __type(name: "UserViewFilterArg") { inputFields { name } }
    other: __type(name: "Other") { fields { name } }
}"#;

fn collection(name: &str, fields: Vec<FieldDescription>) -> Arc<CollectionVersion> {
    let id = format!("{name}-id");
    Arc::new(CollectionVersion::new(name, &id, &id, fields))
}

fn name_field() -> FieldDescription {
    FieldDescription::new(
        "name-id",
        "name",
        FieldKind::Scalar(ScalarKind::NillableString),
        CType::LwwRegister,
    )
}

/// `UserView { name books }` and `Other { name }`.
fn node(books: FieldKind) -> Vec<Arc<CollectionVersion>> {
    vec![
        collection(
            "UserView",
            vec![
                name_field(),
                FieldDescription::new("books-id", "books", books, CType::None),
            ],
        ),
        collection("Other", vec![name_field()]),
    ]
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect()
}

/// The arguments of `UserView`'s `field`.
fn arguments<'a>(shape: &'a Value, field: &str) -> Vec<&'a str> {
    let fields = shape["view"]["fields"].as_array().unwrap();
    let found = fields.iter().find(|item| item["name"] == field).unwrap();
    names(&found["args"])
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.embedded_types.unlisted")]
fn a_field_of_an_unlisted_type_is_left_out_and_the_rest_is_kept() {
    workers::block_on(async {
        for is_array in [true, false] {
            for books in [
                FieldKind::relation("BookView-id", is_array),
                FieldKind::named("BookView", is_array),
            ] {
                let collections = node(books.clone());
                let shape = execute_introspection(&collections, SHAPE)
                    .await
                    .unwrap_or_else(|error| panic!("{books:?}: {error}"));
                assert!(names(&shape["view"]["fields"]).contains(&"name"));
                assert!(!names(&shape["view"]["fields"]).contains(&"books"));
                assert!(names(&shape["filter"]["inputFields"]).contains(&"name"));
                assert!(!names(&shape["filter"]["inputFields"]).contains(&"books"));
                assert!(!arguments(&shape, "COUNT").contains(&"books"));
                assert!(!arguments(&shape, "SUM").contains(&"books"));
                assert!(names(&shape["other"]["fields"]).contains(&"name"));
            }
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.embedded_types.unlisted")]
fn a_field_of_a_listed_type_is_kept() {
    workers::block_on(async {
        let mut collections = node(FieldKind::relation("BookView-id", true));
        collections.push(collection("BookView", vec![name_field()]));
        let shape = execute_introspection(&collections, SHAPE).await.unwrap();
        assert!(names(&shape["view"]["fields"]).contains(&"books"));
        assert!(names(&shape["filter"]["inputFields"]).contains(&"books"));
        assert!(arguments(&shape, "COUNT").contains(&"books"));

        collections[0] = node(FieldKind::named("BookView", true)).swap_remove(0);
        let shape = execute_introspection(&collections, SHAPE).await.unwrap();
        assert!(names(&shape["view"]["fields"]).contains(&"books"));
        assert!(names(&shape["filter"]["inputFields"]).contains(&"books"));
    })
    .unwrap()
}
