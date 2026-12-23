//! Index changes while chunks wait for their vectors
//! (`defra.chunk.embed.deferred.index_rebuild`).

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{NewIndex, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, chunks_have_no_vectors, chunks_have_vectors, chunks_of,
    embedding_status, model_embedded, model_holds, model_is_asked, vectors_written,
};
use super::support::{add_article, body};

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.index_rebuild")]
fn an_index_added_while_chunks_wait_leaves_them_owed() {
    let chunks = chunks_of(3, "rivers");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_holds(true),
        add_article(&body(3, "rivers"), "article"),
        model_is_asked(),
        NewIndex {
            collection: "Article".into(),
            index: IndexSpec {
                fields: vec![IndexField {
                    name: "title".into(),
                    descending: false,
                }],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        embedding_status(json!({ "pending": 3, "failing": 0 }), None),
        chunks_have_no_vectors(&chunks, None),
        model_holds(false),
        vectors_written(None),
        chunks_have_vectors(&chunks, None),
        Request {
            request: r#"query { Article(filter: {title: {_eq: "t"}}) { title } }"#.into(),
            expected_data: json!({ "Article": [{ "title": "t" }] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
