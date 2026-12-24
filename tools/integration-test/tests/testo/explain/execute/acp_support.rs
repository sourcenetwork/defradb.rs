use integration_test::actions::{AddCollection, AddDACPolicy, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::json;

pub const PRIVATE_USERS_POLICY: &str = r#"
name: Private rows
resources:
  - name: users
    relations:
      - name: reader
        types: [actor]
    permissions:
      - name: read
        expr: reader
      - name: share
        expr: reader
      - name: decrypt
        expr: reader
      - name: finalize
      - name: create
        expr: reader
      - name: update
        expr: reader
      - name: delete
"#;

pub fn private_policy() -> AddDACPolicy {
    AddDACPolicy {
        policy: PRIVATE_USERS_POLICY.into(),
        expected_data: json!({ "policyID": m::nonempty_string() }),
        common: Common {
            identity_seed: Some(1),
            capture: captures([("policy", "/policyID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn private_collection() -> AddCollection {
    AddCollection {
        sdl: Text::concat([
            Text::from("type Users @policy(id: \""),
            Text::reference("policy"),
            Text::from("\", resource: \"users\") { name: String }"),
        ]),
        common: Common {
            identity_seed: Some(1),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn private_doc(name: &str, capture: &'static str) -> AddDoc {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name })),
        common: Common {
            identity_seed: Some(1),
            retry: true,
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn read_name(identity_seed: u64, name: &str) -> Request {
    Request {
        request: "query { Users { name } }".into(),
        expected_data: json!({ "Users": [{ "name": name }] }),
        common: Common {
            identity_seed: Some(identity_seed),
            ..Default::default()
        },
        ..Default::default()
    }
}
