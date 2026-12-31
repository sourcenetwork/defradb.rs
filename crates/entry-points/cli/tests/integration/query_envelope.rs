use serde_json::{json, Value};

use super::client_reply::client;

#[test]
#[mantra_macros::req_test("defra.cli.query.envelope")]
fn client_query_requires_data_or_errors() {
    let query = |body: &str| client("query", &["{ Book { title } }"], body);
    for body in [
        "{}",
        r#"{"errors":[]}"#,
        r#"{"extensions":{"warnings":[]}}"#,
    ] {
        let output = query(body);
        assert!(!output.status.success(), "{body}");
        assert!(output.stdout.is_empty(), "{body}: {:?}", output.stdout);
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("GraphQL response must contain data or at least one error"),
            "{body}: {error}"
        );
    }

    for data in [Value::Null, json!({"Book":[{"title":"Light"}]})] {
        let reply = json!({"data":data});
        let output = query(&reply.to_string());
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            reply
        );
    }

    let errors = json!([{"message":"refused", "extensions":{"code":"REFUSED"}}]);
    for reply in [
        json!({"errors":errors}),
        json!({"errors":errors,"data":{"Book":[]}}),
    ] {
        let output = query(&reply.to_string());
        assert!(!output.status.success());
        let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(printed, json!({"errors":errors,"data":reply["data"]}));
        assert!(String::from_utf8_lossy(&output.stderr).contains("server returned error: refused"));
    }
}
