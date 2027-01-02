use defra_core::{build_lens_ipld_blocks, LensModuleParts};
use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, AddDoc, AddLens, LensFile, Request};
use integration_test::m;
use integration_test::scenario::Text;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.function.cid_alias")]
fn an_uppercase_base32_transform_resolves_its_registered_lens() {
    let bytes = super::projection::input_length_module();
    let canonical = build_lens_ipld_blocks(&[LensModuleParts {
        wasm_bytes: &bytes,
        inverse: false,
        arguments: &[],
    }])
    .unwrap()
    .0
    .to_string();
    let uppercase = canonical.to_ascii_uppercase();
    assert_eq!(
        canonical.parse::<::cid::Cid>().unwrap(),
        uppercase.parse::<::cid::Cid>().unwrap()
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("length.wasm");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(super::RUST_CLIENTS),
        actions: vec![
            LensFile { path: path.to_string_lossy().into(), contents: Some(bytes), ..Default::default() }.into(),
            AddLens {
                lens: Lens { lenses: Some(vec![LensModule { path: format!("file://{}", path.display()), arguments: json!({}) }]) },
                expected_data: json!({"lensID":canonical}), ..Default::default()
            }.into(),
            AddCollection {
                sdl: format!("type Users {{ name: String flag: String @function(transform: \"{uppercase}\") }}").into(),
                ..Default::default()
            }.into(),
            AddDoc { collection:"Users".into(), doc_map: Some(json!({"name":"Ada"})), ..Default::default() }.into(),
            Request {
                request: Text::from("{ Users { name flag } }"),
                expected_data: json!({"Users":[{"name":"Ada", "flag":m::nonempty_string()}]}),
                ..Default::default()
            }.into(),
        ], ..Default::default()
    }.execute();
}
