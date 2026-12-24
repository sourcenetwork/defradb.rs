//! A prepared upsert keeps a match its caller may not read out of the
//! documents it updates, under a published policy whose log the node judges
//! ([`crate::common::logged`]).

use crate::common::logged::{request, Logged, OWNER, READERS};

const SDL: &str =
    r#"type Protected @policy(id: "{policy}", resource: "doc") { left: String right: String }"#;
const UPSERT: &str = r#"mutation {
    upsert_Protected(filter: {left: {_eq: "match"}}, add: {left: "created"}, update: {right: "updated"}) { left right }
}"#;

/// The caller of the upsert; its own match is visible to it.
const ALICE: u8 = 2;

#[test]
fn prepared_upsert_keeps_hidden_matches_out_of_its_target_set() {
    workers::block_on(async {
        for has_visible_match in [false, true] {
            let node = Logged::new(READERS, SDL).await;
            let hidden = node
                .add("Protected", r#"{left: "match", right: "hidden"}"#, OWNER)
                .await;
            if has_visible_match {
                node.add("Protected", r#"{left: "match", right: "visible"}"#, ALICE)
                    .await;
            }
            let runner = node.runner(crate::common::logged::Path::Registry);
            let upsert = request(UPSERT, Some(ALICE));
            // Each attempt that asks for an input gets it before the next, as
            // the node's boundary does.
            let mut prepared = runner.prepare_request(&upsert).await.unwrap();
            let result = loop {
                let response = runner
                    .execute_prepared(upsert.clone(), prepared.clone())
                    .await;
                let Some(input) = response.retry_input().cloned() else {
                    break response;
                };
                prepared = runner
                    .resolve_retry_input(&upsert, prepared, &input)
                    .await
                    .unwrap();
            };
            assert!(!result.has_errors(), "{:?}", result.errors);
            let data = result.data.unwrap();
            if has_visible_match {
                assert_eq!(
                    data["upsert_Protected"],
                    serde_json::json!([{ "left": "match", "right": "updated" }])
                );
            } else {
                assert_eq!(
                    data["upsert_Protected"],
                    serde_json::json!([{ "left": "created", "right": null }])
                );
            }
            let owners = node
                .run(
                    &format!(r#"{{ Protected(docID: "{hidden}") {{ right }} }}"#),
                    Some(OWNER),
                )
                .await;
            assert_eq!(
                owners["Protected"],
                serde_json::json!([{ "right": "hidden" }]),
                "the hidden match is untouched (visible match: {has_visible_match})"
            );
        }
    })
    .unwrap()
}
