use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::scenario::{captures, Common, Text, DEFAULT_NODE};
use integration_test::test_case::State;
use integration_test::{m, ClientType};
use serde_json::json;
use testo::prelude::{Action, Multiplier};

fn collection_head(name: &str) -> Request {
    Request {
        request: "query { _commits(filter: {fieldName: {_eq: null}}, order: {height: DESC}, limit: 1) { cid } }".into(),
        common: Common {
            capture: captures([(name, "/data/_commits/0/cid")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.query.cid.snapshot_read")]
fn a_broken_collection_head_does_not_shorten_the_snapshot() {
    let mut state = testo::action::execute(
        State::default(),
        &ClientType::InProcess.apply(&[
            AddCollection {
                sdl: "type City @branchable { city: String rank: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "City".into(),
                doc_map: Some(json!({ "city": "Oslo", "rank": 3 })),
                common: Common {
                    capture: captures([("oslo", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            collection_head("parent").into(),
            Request {
                request: "query { City { _version { cid } } }".into(),
                common: Common {
                    capture: captures([("member", "/data/City/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "City".into(),
                doc_map: Some(json!({ "city": "Rome", "rank": 4 })),
                common: Common {
                    capture: captures([("rome", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            collection_head("tip").into(),
        ]),
    );

    let request = Text::concat([
        Text::from(r#"query { City(cid: ""#),
        Text::reference("tip"),
        Text::from(r#"") { _docID city rank } }"#),
    ]);
    let broken = Request {
        request: request.clone(),
        expected_error: Some("Failed to decode block".into()),
        ..Default::default()
    };
    let complete = Request {
        request,
        expected_data: json!({
            "City": [
                { "_docID": m::r("oslo"), "city": "Oslo", "rank": 3 },
                { "_docID": m::r("rome"), "city": "Rome", "rank": 4 },
            ],
        }),
        common: Common {
            unordered_documents: vec!["/data/City".into()],
            ..Default::default()
        },
        ..Default::default()
    };

    // Keep the tip intact and damage just one block it needs on each read.
    let node = state.node_on(DEFAULT_NODE).unwrap();
    for block in ["parent", "member"] {
        let key = cid::Cid::try_from(state.captures[block].as_str().unwrap())
            .unwrap()
            .to_bytes();
        let original = state.block_on(async {
            let txn = node.database().new_txn(false).await.unwrap();
            let blocks = txn.blockstore().unwrap();
            let original = blocks.get(&key).await.unwrap().unwrap();
            blocks.set(&key, &[0xff]).await.unwrap();
            drop(blocks);
            txn.commit().await.unwrap();
            original
        });
        broken.execute(&mut state);

        state.block_on(async {
            let txn = node.database().new_txn(false).await.unwrap();
            txn.blockstore()
                .unwrap()
                .set(&key, &original)
                .await
                .unwrap();
            txn.commit().await.unwrap();
        });
        complete.execute(&mut state);
    }

    Request {
        request: Text::concat([
            Text::from(r#"query { City(cid: ""#),
            Text::reference("tip"),
            Text::from(r#"", docID: ""#),
            Text::reference("rome"),
            Text::from(r#"") { _docID city rank } }"#),
        ]),
        expected_data: json!({
            "City": [{ "_docID": m::r("rome"), "city": "Rome", "rank": 4 }],
        }),
        ..Default::default()
    }
    .execute(&mut state);
}
