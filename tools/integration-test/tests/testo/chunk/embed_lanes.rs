//! A model that hangs holds up only its own collection
//! (`defra.chunk.embed.deferred.hanging_model`).

use integration_test::actions::{Actions, AddCollection, AddDoc, HANGING_CAPTURE};
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, chunks_have_vectors, chunks_of, embedding_status_within,
    model_embedded,
};
use super::support::{add_article, body};

/// Shorter than the model's own deadline, which a held up chunk would wait for.
const PROMPT_MILLIS: u64 = 15_000;

/// `Note{n}`, whose chunks a model that answers nothing embeds, with one note.
fn hanging_notes(n: usize) -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: Text::concat([
                Text::from(format!(
                    "type Note{n} {{
                        body: String @chunk(maxChars: 64)
                        body_v: [Float32!] @embedding(fields: [\"body\"], "
                )),
                Text::reference(HANGING_CAPTURE),
                Text::from(") @index(vector: {dimensions: 3}) }"),
            ]),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: format!("Note{n}"),
            doc_map: Some(json!({ "body": body(1, "rivers") })),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.hanging_model")]
fn a_model_that_hangs_holds_up_only_its_own_collection() {
    let chunks = chunks_of(3, "rivers");
    let mut actions = vec![model_embedded(&[]), add_embedded_collection(None)];
    for n in 0..2 {
        actions.extend(hanging_notes(n));
    }
    actions.extend([
        add_article(&body(3, "rivers"), "article"),
        embedding_status_within(json!({ "pending": 0, "failing": 0 }), PROMPT_MILLIS, None),
        chunks_have_vectors(&chunks, None),
    ]);
    TestCase::from_actions(actions).execute();
}
