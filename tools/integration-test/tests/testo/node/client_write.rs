use integration_test::actions::{AddCollection, AddDoc};
use integration_test::test_case::State;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::prelude::Multiplier;

use super::client_url::client;

#[test]
#[mantra_macros::req_test("defra.cli.client.write_selector")]
fn document_writes_require_one_selector() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    for verb in ["update", "delete"] {
        let mut args = vec!["document", "--collection-name", "Book", verb];
        if verb == "update" {
            let output = client(&url, &args);
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr)
                .contains("missing required input: --updater is required for update"));
            args.extend(["--updater", r#"{"title":"new"}"#]);
        }
        let missing = client(&url, &args);
        assert!(!missing.status.success());
        let error = String::from_utf8_lossy(&missing.stderr);
        assert!(
            error.contains(&format!(
                "missing required input: --docID or --filter is required for {verb}"
            )),
            "{error}"
        );
        let id = (["--docID", "A"], "--docID <DOC_ID>");
        let filter = (["--filter", r#"{title: {_eq: "B"}}"#], "--filter <FILTER>");
        for ((first, left), (second, right)) in [(id, filter), (filter, id)] {
            let output = client(&url, &[&args[..], &first, &second].concat());
            assert_eq!(output.status.code(), Some(2));
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                error.contains(&format!(
                    "the argument '{left}' cannot be used with '{right}'"
                )),
                "{error}"
            );
        }
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.client.write_selector")]
fn document_writes_use_the_selected_target() {
    let book = |title: &str| AddDoc {
        collection: "Book".into(),
        doc_map: Some(json!({"title": title})),
        ..Default::default()
    };
    let state = testo::action::execute(
        State::default(),
        &ClientType::RustHttp.apply(&[
            AddCollection {
                sdl: "type Book { title: String }".into(),
                ..Default::default()
            }
            .into(),
            book("A").into(),
            book("B").into(),
            book("C").into(),
        ]),
    );
    let url = state.url_on("db").unwrap();
    let rows = || {
        let result = client(
            &url,
            &["query", "{ Book(order: {title: ASC}) { _docID title } }"],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let response: Value = serde_json::from_slice(&result.stdout).unwrap();
        response.get("data").unwrap_or(&response)["Book"].clone()
    };
    let mut expected = rows();
    let first = expected[0]["_docID"].as_str().unwrap().to_owned();
    let write = |args: &[&str]| {
        let result = client(
            &url,
            &[&["document", "--collection-name", "Book"][..], args].concat(),
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    write(&[
        "update",
        "--docID",
        &first,
        "--updater",
        r#"{"title":"A1"}"#,
    ]);
    expected[0]["title"] = json!("A1");
    assert_eq!(rows(), expected);
    write(&[
        "update",
        "--filter",
        r#"{title: {_eq: "B"}}"#,
        "--updater",
        r#"{"title":"B1"}"#,
    ]);
    expected[1]["title"] = json!("B1");
    assert_eq!(rows(), expected);
    write(&["delete", "--docID", &first]);
    assert_eq!(rows(), json!([expected[1], expected[2]]));
    write(&["delete", "--filter", r#"{title: {_eq: "B1"}}"#]);
    assert_eq!(rows(), json!([expected[2]]));
}
