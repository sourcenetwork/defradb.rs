use serde_json::{json, Value};

use super::client_reply::client;

#[test]
#[mantra_macros::req_test("defra.cli.lens.inventory")]
fn lens_list_requires_an_inventory_member() {
    let list = |reply: Value| client("lens", &["list"], &reply.to_string());
    for (reply, reason) in [
        (json!({}), "missing lenses in response"),
        (json!({"other":{}}), "missing lenses in response"),
        (json!([]), "missing lenses in response"),
        (json!({"lenses":[]}), "unexpected lenses: []"),
    ] {
        let output = list(reply);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty(), "{:?}", output.stdout);
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(reason), "{error}");
    }

    let stored = json!({
        "id1": {"Lenses":[{"Path":"left"},{"Path":"right"}]},
        "id2": {"Lenses":[{"Path":"other"}]}
    });
    for inventory in [Value::Null, json!({}), stored] {
        let output = list(json!({"lenses":inventory}));
        assert!(output.status.success(), "{:?}", output.stderr);
        let expected = if inventory.is_null() {
            json!({})
        } else {
            inventory
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            expected
        );
    }
}
