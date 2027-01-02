use integration_test::actions::{
    Actions, AddCollection, AddDoc, DeleteDoc, HttpAuth, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::{json, Value};

fn owner() -> Common {
    Common {
        identity_seed: Some(1),
        ..Default::default()
    }
}

fn begin() -> Actions {
    TxnBegin {
        common: owner(),
        ..Default::default()
    }
    .into()
}

fn commit(txn: usize) -> Actions {
    TxnCommit {
        txn,
        common: owner(),
        ..Default::default()
    }
    .into()
}

fn add(txn: usize, first: &str, second: &str) -> Actions {
    let id = || m::all(json!([m::doc_id(), m::unique("created")]));
    AddDoc {
        txn: Some(txn),
        collection: "Items".into(),
        docs: Some(vec![json!({ "name": first }), json!({ "name": second })]),
        expected_data: json!({ "docIDs": [id(), id()] }),
        common: Common {
            capture: captures([(first, "/docIDs/0"), (second, "/docIDs/1")]),
            ..owner()
        },
        ..Default::default()
    }
    .into()
}

fn page(txn: Option<usize>, total: usize, limit: usize, offset: usize, ids: Value) -> Actions {
    HttpAuth {
        txn,
        get: Some(format!("/api/v0/collections/Items?limit={limit}&offset={offset}").into()),
        expected_data: json!({
            "status": 200,
            "body": {
                "doc_ids": ids,
                "total": total,
                "limit": limit,
                "offset": offset,
                "has_more": offset + limit < total,
            },
        }),
        common: owner(),
        ..Default::default()
    }
    .into()
}

fn all_ids(visible: &[&str]) -> Value {
    m::unordered(Value::Array(
        visible.iter().map(|name| m::r(name)).collect(),
    ))
}

fn pages(txn: Option<usize>, view: &str, visible: &[&str], limit: usize) -> [Actions; 4] {
    let total = visible.len();
    // The API does not promise insertion order. Bind the full list's positions
    // only after checking it contains exactly the IDs returned by the creates.
    let order: Vec<_> = (0..total).map(|i| m::same(&format!("{view}{i}"))).collect();
    let full = m::all(json!([all_ids(visible), order]));
    [
        page(txn, total, total, 0, full),
        page(txn, total, limit, 0, json!(order[..limit])),
        page(txn, total, limit, 1, json!(order[1..=limit])),
        page(txn, total, limit, total, json!([])),
    ]
}

#[test]
#[mantra_macros::req_test("defra.txn.docs.rest-id-pages")]
fn document_id_pages_count_and_list_the_same_transaction() {
    let committed = ["one", "two"];
    let pending = ["one", "two", "three", "four"];
    let outside = || page(None, committed.len(), 2, 0, all_ids(&committed));
    let mut actions = vec![
        AddCollection {
            sdl: "type Items { name: String }".into(),
            ..Default::default()
        }
        .into(),
        begin(),
        add(0, "one", "two"),
    ];
    actions.extend(pages(Some(0), "inside", &committed, 1));
    actions.push(page(None, 0, 2, 0, json!([])));
    actions.push(commit(0));
    actions.extend(pages(None, "outside", &committed, 1));

    actions.push(begin());
    actions.push(add(1, "three", "four"));
    actions.extend(pages(Some(1), "pending", &pending, 2));
    actions.extend(pages(None, "outside", &committed, 1));
    actions.push(
        TxnDiscard {
            txn: 1,
            common: owner(),
            ..Default::default()
        }
        .into(),
    );
    actions.push(outside());

    actions.push(begin());
    actions.push(
        DeleteDoc {
            txn: Some(2),
            collection: "Items".into(),
            doc_id: Text::reference("one"),
            common: owner(),
            ..Default::default()
        }
        .into(),
    );
    actions.push(page(Some(2), 1, 2, 0, json!([m::r("two")])));
    actions.push(page(Some(2), 1, 2, 2, json!([])));
    actions.push(outside());
    actions.push(commit(2));
    actions.push(page(None, 1, 2, 0, json!([m::r("two")])));
    actions.push(page(None, 1, 2, 2, json!([])));
    actions.push(begin());
    actions.push(page(Some(3), 1, 2, 0, json!([m::r("two")])));
    actions.push(commit(3));

    TestCase {
        id: integration_test::scenario_id!(),
        // Only Rust exposes GET /collections/{name} for ID pages, and the
        // in-process client has no HTTP server. The CLI has no command to
        // list a collection's document IDs, so its HttpAuth adapter would
        // just repeat the same request against the Rust HTTP server.
        client_types: Some(&[ClientType::RustHttp]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
