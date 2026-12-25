use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, AddView, LensFile, PatchCollection, Request,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn module(extra: &str, grow: bool) -> Vec<u8> {
    let growth = if grow {
        "ref.null func i32.const 20001 table.grow 0 i32.const -1 i32.eq if unreachable end"
    } else {
        ""
    };
    wat::parse_str(format!(
        r#"(module
        (import "lens" "next" (func $next (result i32)))
        (memory (export "memory") 1)
        {extra}
        (func (export "alloc") (param i32) (result i32) i32.const 1024)
        (func (export "set_param") (param i32) (result i32) i32.const 0)
        (func (export "transform") (export "inverse") (result i32)
            (local $p i32)
            {growth}
            call $next local.tee $p i32.load8_u i32.const 127 i32.eq
            if i32.const 0 return end
            local.get $p))"#
    ))
    .unwrap()
}

fn scenario(id: &'static str, extra: &str, grow: bool, count: usize, migration: bool) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("identity.wasm");
    let lens = Lens {
        lenses: Some(
            (0..count)
                .map(|_| LensModule {
                    path: format!("file://{}", path.display()),
                    arguments: json!(null),
                })
                .collect(),
        ),
    };
    let mut case = TestCase {
        id,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(module(extra, grow)),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name":"Ada"})),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    };
    if migration {
        case.actions.push(PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"extra","Kind":"String"}}]"#.into(),
            lens: Some(lens),
            ..Default::default()
        }.into());
        case.actions.push(
            Request {
                request: "{ Users { name extra } }".into(),
                expected_data: json!({"Users":[{"name":"Ada", "extra":null}]}),
                ..Default::default()
            }
            .into(),
        );
    } else {
        case.actions.push(
            AddLens {
                lens,
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
        case.actions.push(
            AddView {
                query: "Users { name }".into(),
                sdl: "type Results @materialized(if: false) { name: String }".into(),
                transform_cid: Some(Text::reference("lens")),
                ..Default::default()
            }
            .into(),
        );
        case.actions.push(
            Request {
                request: "{ Results { name } }".into(),
                expected_data: json!({"Results":[{"name":"Ada"}]}),
                ..Default::default()
            }
            .into(),
        );
    }
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.lens.pooling")]
fn compatible_lenses_migrate_documents() {
    scenario(integration_test::scenario_id!(), "", false, 1, true);
}

#[test]
#[mantra_macros::req_test("defra.lens.pooling")]
fn extra_memories_keep_working() {
    scenario(
        integration_test::scenario_id!(),
        "(memory 1)",
        false,
        1,
        true,
    );
}

#[test]
#[mantra_macros::req_test("defra.lens.pooling")]
fn growing_tables_keep_working() {
    scenario(
        integration_test::scenario_id!(),
        "(table 1 funcref)",
        true,
        1,
        true,
    );
}

#[test]
#[mantra_macros::req_test("defra.lens.pooling")]
fn a_long_streaming_pipeline_keeps_working() {
    scenario(integration_test::scenario_id!(), "", false, 128, false);
}
