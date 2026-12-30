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
