use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::scenario::{captures, Common, Text, DEFAULT_NODE};
use integration_test::test_case::State;
use integration_test::{m, ClientType};
use serde_json::json;
use testo::prelude::{Action, Multiplier};

#[test]
#[mantra_macros::req_test("defra.query.cid.ancestor_read")]
fn a_broken_link_fails_the_read_instead_of_erasing_a_field() {
    let mut state = testo::action::execute(
        State::default(),
        &ClientType::InProcess.apply(&[
            AddCollection {
                sdl: "type City { city: String rank: Int }".into(),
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
            Request {
                request: r#"query {
                    City {
                        _version {
                            cid
                            links(filter: {fieldName: {_eq: "city"}}) { cid }
                        }
                    }
                }"#
                .into(),
                common: Common {
                    capture: captures([
                        ("commit", "/data/City/0/_version/0/cid"),
                        ("city", "/data/City/0/_version/0/links/0/cid"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ]),
    );

    // Only the in-process node exposes the block bytes behind the captured link.
    let node = state.node_on(DEFAULT_NODE).unwrap();
    let key = cid::Cid::try_from(state.captures["city"].as_str().unwrap())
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

    let request = Text::concat([
        Text::from(r#"query { City(cid: ""#),
        Text::reference("commit"),
        Text::from(r#"") { _docID city rank } }"#),
    ]);
    Request {
        request: request.clone(),
        expected_error: Some("Failed to decode block".into()),
        ..Default::default()
    }
    .execute(&mut state);

    state.block_on(async {
        let txn = node.database().new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&key, &original)
            .await
            .unwrap();
        txn.commit().await.unwrap();
    });
    Request {
        request,
        expected_data: json!({
            "City": [{ "_docID": m::r("oslo"), "city": "Oslo", "rank": 3 }],
        }),
        ..Default::default()
    }
    .execute(&mut state);
}
