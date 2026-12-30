//! The version-ID batch has no statement in the transaction registry.
use integration_test::{actions::AddCollection, test_case::State, ClientType};
use net::http::{Client, StatusCode};
use serde_json::Value;
use testo::prelude::Multiplier;

#[test]
#[mantra_macros::req_test("defra.collection_version.delete_transaction")]
fn a_version_delete_cannot_escape_discard() {
    let state = testo::action::execute(State::default(),
        &ClientType::RustHttp.apply(&[AddCollection {
            sdl: "type Users { name: String } type Books { title: String } type Notes { text: String }".into(),
            ..Default::default()
        }.into()]));
    state
        .http_on("db", |client| async move {
            let http = Client::new(edge::testing::edge());
            let url = format!("{}/api/v0/collections/versions", client.base_url());
            let versions = async || {
                let mut ids = client
                    .collection_versions()
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|v| (v.name, v.version_id))
                    .collect::<std::collections::BTreeMap<_, _>>();
                ["Users", "Books", "Notes"].map(|name| ids.remove(name))
            };
            let before = versions().await;
            let [Some(users), Some(books), Some(notes)] = &before else {
                panic!("missing original versions: {before:?}")
            };
            let targets = [users, books];
            let tx = client.tx_begin(false).await.unwrap().id.to_string();
            let refused = http
                .delete(&url)
                .header("x-defradb-tx", tx.as_str())
                .json(&targets)
                .send()
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                refused.json::<Value>().await.unwrap()["error"],
                "collection version deletion does not run in a transaction"
            );
            assert_eq!(versions().await, before);
            client.tx_discard(&tx).await.unwrap();
            assert_eq!(versions().await, before);

            let standalone = http.delete(&url).json(&targets).send().await.unwrap();
            assert_eq!(standalone.status(), StatusCode::OK);
            assert_eq!(versions().await, [None, None, Some(notes.clone())]);
            let empty = http
                .delete(&url)
                .header("x-defradb-tx", "")
                .json(&[notes])
                .send()
                .await
                .unwrap();
            assert_eq!(empty.status(), StatusCode::OK);
            assert_eq!(versions().await, [None, None, None]);
        })
        .unwrap();
}
