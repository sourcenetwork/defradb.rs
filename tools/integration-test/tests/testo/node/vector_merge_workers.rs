//! A node told to merge its DiskANN indexes on several threads takes its
//! whole backlog into the graph and answers with the nearest documents.

use defra_node::VectorMergeWorkers;
use integration_test::actions::{AddCollection, AwaitVectorMerge, NewNode, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Past DiskANN's 1024-vector training threshold by a few hundred vectors,
/// which the sweep merges into the trained graph.
const NOTES: usize = 1_500;
/// Documents per create request, within the CLI's argument limit.
const BATCH: usize = 200;
#[test]
#[mantra_macros::req_test("defra.node.vector_merge_workers")]
fn a_node_merging_on_several_threads_returns_the_nearest_documents() {
    let added = |first: usize| {
        let last = NOTES.min(first + BATCH);
        let notes = (first..last)
            .map(|i| format!("{{title: \"n{i}\", embedding: [{i}, 1, 0, 0]}}"))
            .collect::<Vec<_>>()
            .join(", ");
        Request {
            request: format!("mutation {{ add_Note(input: [{notes}]) {{ title }} }}").into(),
            expected_data: json!({ "add_Note": m::length((last - first) as u64) }),
            ..Default::default()
        }
    };
    let mut actions = vec![
        NewNode {
            vector_merge_workers: Some(VectorMergeWorkers::Count(4.try_into().unwrap())),
            vector_index_sweep_ms: Some(50),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"
                type Note {
                    title: String
                    embedding: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE, R: 8, m: 2}})
                }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend((0..NOTES).step_by(BATCH).map(|first| added(first).into()));
    actions.push(AwaitVectorMerge::default().into());
    actions.push(
        Request {
            request: r#"
                query {
                    Note(limit: 5, order: {_alias: {sim: DESC}}) {
                        title
                        sim: SIMILARITY(embedding: {vector: [0, 1, 0, 0]})
                    }
                }
            "#
            .into(),
            expected_data: json!({
                "Note": (0..5).map(|i| json!({
                    "title": format!("n{i}"),
                    "sim": m::similarity_score("COSINE", json!([i, 1, 0, 0]), json!([0, 1, 0, 0])),
                })).collect::<Vec<_>>(),
            }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
