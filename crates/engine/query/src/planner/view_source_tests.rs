use schema::{CType, CollectionSetDescription, CollectionVersion, FieldDescription, FieldKind};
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

/// `Category { children: [Category] }`, whose field names no collection, and
/// `Domain { routes: [Route] }`, whose field names a place in the set the two
/// types were defined in.
fn planner_of_self_references() -> Planner {
    let list = |name: &str, relative_id: &str| {
        FieldDescription::new(
            name,
            name,
            FieldKind::self_ref(relative_id, true),
            CType::None,
        )
    };
    let title = || FieldDescription::new("t", "title", FieldKind::string(), CType::LwwRegister);
    let collection = |name: &str, fields| {
        CollectionVersion::new(name, format!("v-{name}"), format!("id-{name}"), fields)
    };
    let member = |relative_id| CollectionSetDescription {
        collection_set_id: "set".into(),
        relative_id,
    };
    Planner::new(vec![
        collection("Category", vec![title(), list("children", "")]),
        collection("Domain", vec![title(), list("routes", "1")]).with_collection_set(member(0)),
        collection("Route", vec![title(), list("after", "1")]).with_collection_set(member(1)),
    ])
}

/// A list of the same type, or of a type defined in the same set, is ordered
/// by docID as any related list is, at every depth, and so is an aggregate
/// over one.
#[test]
#[mantra_macros::req_test("defra.view.order.nested")]
fn lists_of_self_references_are_in_docid_order() {
    let planner = planner_of_self_references();
    for (root, outer, inner) in [
        ("Category", "children", "children"),
        ("Domain", "routes", "after"),
    ] {
        let query = json!({
            "Name": root,
            "Fields": [
                {
                    "Name": outer,
                    "Alias": null,
                    "Limit": 1,
                    "Fields": [{
                        "Name": inner,
                        "Alias": null,
                        "Fields": [{ "Name": "title", "Alias": null }],
                    }],
                },
                {
                    "Name": "COUNT",
                    "Alias": null,
                    "Targets": [{ "HostName": outer, "ChildName": "" }],
                },
            ],
        });
        let select = planner.view_source_select("SomeView", &query).unwrap();
        let by_doc_id = |order: &Option<OrderBy>| {
            let conditions = &order.as_ref().expect("ordered").conditions;
            conditions.len() == 1 && conditions[0].fields == [DOC_ID]
        };
        let nested = |select: &Select| match &select.fields[0] {
            Requestable::Select(nested) => (**nested).clone(),
            other => panic!("{other:?} is no list"),
        };
        let list = nested(&select);
        assert!(by_doc_id(&list.order_by) && list.read_once, "{root}");
        assert!(by_doc_id(&nested(&list).order_by), "{root}: {inner}");
        let Requestable::Aggregate(count) = &select.fields[1] else {
            panic!("{:?} is no aggregate", select.fields[1]);
        };
        assert!(by_doc_id(&count.targets[0].order), "{root}: COUNT");
    }
}
