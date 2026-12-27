use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, AddDoc, AddLens, LensFile, Request};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

pub(super) fn field_probe(field: u8, absent: &str, present: &str) -> Vec<u8> {
    let absent_len = absent.len();
    let present_len = present.len();
    let absent = absent.replace('"', r"\22");
    let present = present.replace('"', r"\22");
    wat::parse_str(&format!(
        r#"(module
          (import "lens" "next" (func $next (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 32) "\01\{absent_len:02x}\00\00\00{absent}")
          (data (i32.const 64) "\01\{present_len:02x}\00\00\00{present}")
          (func (export "alloc") (param i32) (result i32) i32.const 1024)
          (func (export "transform") (result i32)
            (local $p i32) (local $end i32)
            call $next local.tee $p i32.load8_u i32.const 127 i32.eq
            if i32.const 0 return end
            local.get $p local.get $p i32.const 1 i32.add i32.load
            i32.add i32.const 5 i32.add local.set $end
            local.get $p i32.const 5 i32.add local.set $p
            block $done
              loop $scan
                local.get $p i32.const 3 i32.add local.get $end i32.gt_u br_if $done
                local.get $p i32.load8_u i32.const 34 i32.eq
                local.get $p i32.const 1 i32.add i32.load8_u i32.const {field} i32.eq i32.and
                local.get $p i32.const 2 i32.add i32.load8_u i32.const 34 i32.eq i32.and
                if i32.const 64 return end
                local.get $p i32.const 1 i32.add local.set $p br $scan
              end
            end
            i32.const 32))"#
    ))
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.query.function.compute")]
fn a_filter_recheck_never_feeds_a_virtual_value_back_to_the_guest() {
    // The guest returns 2 if its input carries "f", otherwise 1. Feeding its
    // first output into a second evaluation would therefore change the filter.
    let bytes = field_probe(b'f', r#"{"f":1}"#, r#"{"f":2}"#);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("self-input.wasm");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(super::RUST_CLIENTS),
        actions: vec![
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(bytes),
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
                    Text::from("type Users { name: String age: Int f: Int @function(transform: \""),
                    Text::reference("lens"),
                    Text::from("\") }"),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name":"Ada", "age":1})),
                common: Common {
                    capture: captures([("ada", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { name f } }".into(),
                expected_data: json!({"Users":[{"name":"Ada", "f":1}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::concat([
                    Text::from("mutation { update_Users(docID: [\""),
                    Text::reference("ada"),
                    Text::from("\"], filter: {f: {_eq: 1}}, input: {age:2}) { name age f } }"),
                ]),
                expected_data: json!({"update_Users":[{"name":"Ada", "age":2, "f":1}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
