use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, AddView, ConfigureMigration, GetCollections, LensFile,
    PatchCollection, Request, SetActiveCollectionVersion,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

// Read from memory so the compiler cannot fold the NaN arithmetic at compile time.
fn module() -> Vec<u8> {
    wat::parse_str(
        r#"
        (module
          (import "lens" "next" (func $next (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 32) "\01\1b\00\00\00{\22bits\22:\220000000000000000\22}")
          (data (i32.const 128) "0123456789abcdef")
          (data (i32.const 256) "\34\12\00\00\00\00\f8\ff")
          (func (export "alloc") (param i32) (result i32) i32.const 1024)
          (func (export "set_param") (param i32) (result i32) i32.const 0)
          (func (export "transform") (export "inverse") (result i32)
            (local $bits i64) (local $digit i32) (local $ptr i32)
            call $next
            local.tee $ptr
            i32.load8_u
            i32.const 127
            i32.eq
            ;; Hand the end-of-stream record on: a host reads the type at the pointer.
            if local.get $ptr return end
            i32.const 256
            f64.load
            f64.const 0
            f64.add
            i64.reinterpret_f64
            local.set $bits
            loop $hex
              i32.const 46
              local.get $digit
              i32.add
              i32.const 128
              local.get $bits
              i64.const 60
              i64.shr_u
              i32.wrap_i64
              i32.add
              i32.load8_u
              i32.store8
              local.get $bits
              i64.const 4
              i64.shl
              local.set $bits
              local.get $digit
              i32.const 1
              i32.add
              local.tee $digit
              i32.const 16
              i32.lt_u
              br_if $hex
            end
            i32.const 32))
    "#,
    )
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.lens.nan_canonical")]
fn arithmetic_nan_bits_are_canonical_through_a_registered_lens() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nan.wasm");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(module()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Inputs { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        path: format!("file://{}", path.display()),
                        arguments: json!(null),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Inputs { value }".into(),
                sdl: "type Results @materialized(if: false) { bits: String }".into(),
                transform_cid: Some(Text::reference("lens")),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Inputs".into(),
                doc_map: Some(json!({"value": 1})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Results { bits } }".into(),
                expected_data: json!({"Results": [{"bits": "7ff8000000000000"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A document of the newer version is read back through the migration's
/// `inverse` once the older version is active.
#[test]
#[mantra_macros::req_test("defra.lens.nan_canonical")]
fn arithmetic_nan_bits_are_canonical_through_an_inverse_migration() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nan.wasm");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(module()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Results { bits: String }".into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{ "op": "add", "path": "/Results/Fields/-", "value": {"Name": "extra", "Kind": "Int"} }]"#
                    .into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                common: Common {
                    capture: captures([("version2", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            ConfigureMigration {
                source_version_id: Text::reference("version1"),
                destination_version_id: Text::reference("version2"),
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        path: format!("file://{}", path.display()),
                        arguments: json!(null),
                    }]),
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Results".into(),
                doc_map: Some(json!({"bits": "stored", "extra": 1})),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("version1"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Results { bits } }".into(),
                expected_data: json!({"Results": [{"bits": "7ff8000000000000"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
