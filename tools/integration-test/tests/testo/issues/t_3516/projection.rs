use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, AddDACPolicy, AddDoc, AddLens, LensFile, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

pub(super) fn input_length_module() -> Vec<u8> {
    wat::parse_str(
        r#"(module
      (import "lens" "next" (func $next (result i32)))
      (memory (export "memory") 1)
      (data (i32.const 32) "\01\13\00\00\00{\22flag\22:\2200000000\22}")
      (data (i32.const 128) "0123456789abcdef")
      (func (export "alloc") (param i32) (result i32) i32.const 1024)
      (func (export "transform") (result i32)
        (local $p i32) (local $bits i32) (local $digit i32)
        call $next local.tee $p i32.load8_u i32.const 127 i32.eq
        if i32.const 0 return end
        local.get $p i32.const 1 i32.add i32.load local.set $bits
        loop $hex
          i32.const 46 local.get $digit i32.add
          i32.const 128 local.get $bits i32.const 28 i32.shr_u i32.add i32.load8_u
          i32.store8
          local.get $bits i32.const 4 i32.shl local.set $bits
          local.get $digit i32.const 1 i32.add local.tee $digit i32.const 8 i32.lt_u
          br_if $hex
        end
        i32.const 32))"#,
    )
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.query.function.stored_input")]
fn selecting_a_join_does_not_change_the_guest_input() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("input-length.wasm");
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(super::RUST_CLIENTS),
        actions: vec![
            LensFile { path: path.to_string_lossy().into(), contents: Some(input_length_module()), ..Default::default() }.into(),
            AddLens {
                lens: Lens { lenses: Some(vec![LensModule { path: format!("file://{}", path.display()), arguments: json!({}) }]) },
                common: Common { capture: captures([("lens", "/lensID")]), ..Default::default() },
                ..Default::default()
            }.into(),
            AddDACPolicy {
                policy: "description: test\nname: test\nresources:\n- name: authors\n  permissions:\n  - name: read\n    expr: reader\n  - name: update\n  - name: delete\n  relations:\n  - name: reader\n    types:\n    - actor\n".into(),
                common: Common { capture: captures([("policy", "/policyID")]), ..owner.clone() },
                ..Default::default()
            }.into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from("type Author @policy(id: \""), Text::reference("policy"),
                    Text::from("\", resource: \"authors\") { name: String books: [Book] flag: String @function(transform: \""),
                    Text::reference("lens"), Text::from("\") } type Book { title: String author: Author }"),
                ]), ..Default::default()
            }.into(),
            AddDoc {
                collection: "Author".into(), doc_map: Some(json!({"name":"Ada"})),
                common: Common { capture: captures([("author", "/docID")]), ..owner.clone() }, ..Default::default()
            }.into(),
            AddDoc {
                collection: "Book".into(), doc_map: Some(json!({"title":"One", "_authorID": m::r("author")})),
                common: owner.clone(), ..Default::default()
            }.into(),
            Request {
                request: "{ Author { name flag } }".into(),
                expected_data: json!({"Author":[{"name":"Ada", "flag":m::nonempty_string()}]}),
                common: Common { capture: captures([("flag", "/data/Author/0/flag")]), ..owner.clone() }, ..Default::default()
            }.into(),
            Request {
                request: "{ Author { name flag books { title } } }".into(),
                expected_data: json!({"Author":[{"name":"Ada", "flag":m::r("flag"), "books":[{"title":"One"}]}]}),
                common: owner, ..Default::default()
            }.into(),
        ], ..Default::default()
    }.execute();
}
