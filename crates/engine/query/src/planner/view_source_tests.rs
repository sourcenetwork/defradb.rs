use schema::{CType, CollectionVersion, FieldDescription, FieldKind};
use serde_json::{json, Value};

use super::*;

/// A planner over one `User` collection.
fn planner() -> Planner {
    let field =
        |id: &str, name: &str, kind| FieldDescription::new(id, name, kind, CType::LwwRegister);
    let user = CollectionVersion::new(
        "User",
        "v1",
        "users",
        vec![
            field("1", "_docID", FieldKind::doc_id()),
            field("2", "name", FieldKind::string()),
        ],
    );
    Planner::new(vec![user])
}

fn users() -> Value {
    json!({
        "Name": "User",
        "Fields": [{ "Name": "name", "Alias": null }],
        "OrderBy": null,
    })
}

fn order_of(planner: &Planner, view: &str, query: &Value) -> Vec<Vec<String>> {
    planner
        .view_source_select(view, query)
        .unwrap()
        .order_by
        .map(|order| {
            order
                .conditions
                .into_iter()
                .map(|condition| condition.fields)
                .collect()
        })
        .unwrap_or_default()
}

/// The view a Single build computes is not sorted; every other view, one the
/// build reads included, is read in docID order.
#[test]
#[mantra_macros::req_test("defra.view.order.lens_input")]
fn only_the_view_a_single_build_computes_is_left_unordered() {
    let query = users();
    let by_doc_id = vec![vec!["_docID".to_string()]];
    assert_eq!(order_of(&planner(), "UserView", &query), by_doc_id);
    let building = planner().with_view_sources("UserView");
    assert!(order_of(&building, "UserView", &query).is_empty());
    assert_eq!(order_of(&building, "InnerView", &query), by_doc_id);
}
