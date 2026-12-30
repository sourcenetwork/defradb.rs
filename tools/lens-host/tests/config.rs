use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

fn run(config: Value) -> Output {
    let file = tempfile::NamedTempFile::new().unwrap();
    serde_json::to_writer(file.as_file(), &config).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lens-host"))
        .arg(file.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"[{"n":7},null]"#)
        .unwrap();
    child.wait_with_output().unwrap()
}

// The guest does a finite amount of work before reading each document. Even an
// accidentally unbounded host returns, so the negative case cannot hang CI.
fn finite_guest(iterations: u32) -> lens::LensConfig {
    let wasm = wat::parse_str(format!(
        r#"(module
        (import "lens" "next" (func $next (result i32)))
        (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 1024)
        (func (export "transform") (result i32) (local $left i32)
            i32.const {iterations} local.set $left
            loop $work
                local.get $left i32.const 1 i32.sub local.tee $left br_if $work
            end
            call $next))"#
    ))
    .unwrap();
    lens::LensConfig::new("v1", "v2", lens::LensModule::from_bytes(wasm))
}

#[nuclei::test]
#[mantra_macros::req_test("defra.collection_version.migrations.host_limits")]
async fn the_host_and_database_share_document_limits() {
    let store = lens::default_store().unwrap();
    for iterations in [1, 1_000_000] {
        let config = finite_guest(iterations);
        let output = run(serde_json::to_value(&config).unwrap());
        let id = store.add(config).await.unwrap();
        let doc = serde_json::from_value(json!({"n": 7})).unwrap();
        let result = store.transform_doc(&id, doc, false).await;
        if iterations == 1 {
            let transformed = result.unwrap();
            assert_eq!(transformed["n"], 7);
            assert!(output.status.success(), "{:?}", output.stderr);
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout).unwrap(),
                json!([transformed, null])
            );
        } else {
            assert!(matches!(result, Err(lens::Error::FuelLimit)));
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
            assert_eq!(
                String::from_utf8(output.stderr).unwrap().trim(),
                lens::Error::FuelLimit.to_string()
            );
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.migrations.host_config")]
fn the_host_never_runs_an_unrecognized_list_as_identity() {
    for config in [json!({"LENSES":[{}]}), json!({"Lenses":[],"LENSES":[{}]})] {
        let output = run(config);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("unknown field `LENSES`"), "{error}");
    }

    for config in [
        json!({}),
        json!({"Lenses":[]}),
        json!({"Lens":[], "SourceSchemaVersionID":"source", "DestinationSchemaVersionID":"destination"}),
        json!({"lenses":[], "SourceCollectionVersionID":"source", "DestinationCollectionVersionID":"destination"}),
    ] {
        let output = run(config);
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            json!([{"n":7},null])
        );
    }

    // A recognized nonempty list reaches module preparation, not identity.
    let output = run(json!({"lenses":[{}]}));
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("lens module must have either path or module bytes"),
        "{error}"
    );
}
