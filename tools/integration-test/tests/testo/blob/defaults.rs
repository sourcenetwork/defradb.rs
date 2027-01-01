//! A `Blob` field with no `@pieces` names the default sizes (`defra.blob.pieces.default`).

use integration_test::test_case::TestCase;
use integration_test::ClientType;

use super::support::{add, lists_pieces, pieces, recording};

/// Go records no piece settings for a `Blob` field, so the listed `Pieces` are
/// Rust's.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.blob.pieces.default")]
fn a_bare_blob_field_names_the_default_sizes() {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            add(recording(None)),
            lists_pieces("Recording", "audio", pieces(64, 128, 512)),
            add("type Note { audio: Blob @pieces(min: 64, avg: 128, max: 512) }".to_owned()),
            lists_pieces("Note", "audio", pieces(64, 128, 512)),
        ])
    }
    .execute();
}
