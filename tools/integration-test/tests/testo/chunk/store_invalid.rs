//! `@chunk` refuses a store it does not know (`defra.chunk.store.invalid`).

use integration_test::actions::AddCollection;
use integration_test::test_case::TestCase;

#[test]
#[mantra_macros::req_test("defra.chunk.store.invalid")]
fn an_unknown_store_is_refused() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Note { body: String @chunk(store: PARTS) }".into(),
            expected_error: Some(
                "@chunk store must be COLLECTION or INDEX. Field: Note.body".into(),
            ),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Note { body: String }".into(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
