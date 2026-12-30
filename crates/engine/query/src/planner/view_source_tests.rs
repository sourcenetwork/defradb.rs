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

/// Only an unordered view is not sorted; every other view is read in docID
/// order.
#[test]
#[mantra_macros::req_test("defra.view.order.lens_input")]
fn only_an_unordered_view_is_not_sorted() {
    let query = users();
    let by_doc_id = vec![vec!["_docID".to_string()]];
    assert_eq!(order_of(&planner(), "UserView", &query), by_doc_id);
    let unordered = planner().with_view_orders(ViewOrders {
        unordered: ["UserView".to_string()].into_iter().collect(),
        ..Default::default()
    });
    assert!(order_of(&unordered, "UserView", &query).is_empty());
    assert_eq!(order_of(&unordered, "InnerView", &query), by_doc_id);
}
