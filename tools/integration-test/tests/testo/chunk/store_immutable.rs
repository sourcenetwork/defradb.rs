//! A field's `@chunk` store cannot change between versions (`defra.chunk.store.immutable`).

use integration_test::actions::{AddCollection, PatchCollection};
use integration_test::test_case::TestCase;

#[test]
#[mantra_macros::req_test("defra.chunk.store.immutable")]
fn a_patch_that_changes_the_store_is_refused() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Note { body: String @chunk(store: COLLECTION) }".into(),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            // The default store is omitted when serialized, so the first named store is added.
            patch: r#"[{"op":"add","path":"/Note/ChunkedFields/0/Store","value":"INDEX"}]"#.into(),
            expected_error: Some("Changed: the @chunk store".into()),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
