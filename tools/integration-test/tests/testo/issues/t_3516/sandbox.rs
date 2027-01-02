use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, LensFile, Request, TxnBegin, TxnCommit,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

// One-page memory and alloc, with a transform that loops without taking input.
const LOOPING: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x0a, 0x02, 0x60, 0x00, 0x01, 0x7f, 0x60,
    0x01, 0x7f, 0x01, 0x7f, 0x02, 0x0d, 0x01, 0x04, b'l', b'e', b'n', b's', 0x04, b'n', b'e', b'x',
    b't', 0x00, 0x00, 0x03, 0x03, 0x02, 0x01, 0x00, 0x05, 0x03, 0x01, 0x00, 0x01, 0x07, 0x1e, 0x03,
    0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, 0x05, b'a', b'l', b'l', b'o', b'c', 0x00,
    0x01, 0x09, b't', b'r', b'a', b'n', b's', b'f', b'o', b'r', b'm', 0x00, 0x02, 0x0a, 0x11, 0x02,
    0x05, 0x00, 0x41, 0x80, 0x08, 0x0b, 0x09, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x41, 0x00, 0x0b,
];

#[test]
#[mantra_macros::req_test("defra.query.function.sandbox")]
fn a_fuel_trap_does_not_commit_the_selected_update() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("loop.wasm");
    let failure = "function field stalled failed: lens transform ran out of fuel for one document";
    let update = "mutation { update_Users(input: {name:\"Grace\"}) { name stalled } }";
    let unchanged = json!({"Users":[{"name":"Ada"}]});
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(super::RUST_CLIENTS),
        actions: vec![
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(LOOPING.to_vec()),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        path: format!("file://{}", path.display()),
                        arguments: json!({}),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from("type Users { name: String stalled: String @function(transform: \""),
                    Text::reference("lens"),
                    Text::from("\") }"),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name":"Ada"})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { name } }".into(),
                expected_data: unchanged.clone(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { stalled } }".into(),
                expected_error: Some(failure.into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: update.into(),
                expected_error: Some(failure.into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { name } }".into(),
                expected_data: unchanged.clone(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            Request {
                txn: Some(0),
                request: update.into(),
                expected_error: Some(failure.into()),
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: "{ Users { name } }".into(),
                expected_data: unchanged.clone(),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { name } }".into(),
                expected_data: unchanged,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
