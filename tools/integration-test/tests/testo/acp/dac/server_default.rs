//! Document access control on `defradb start`: on unless the node is started
//! with `--document-acp-type none`, which refuses a collection under a policy.
//! Each node is a `defradb start` process of its own.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, NewNode, Request, UpdateDoc,
};
use integration_test::m;
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const POLICY: &str = r#"
name: test
resources:
- name: users
  relations:
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: update
  - name: delete
  - name: finalize
"#;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const REFUSED: &str = "collection Users names a policy, but this node runs without document access control (--document-acp-type none); start it with --document-acp-type local to add a collection under a policy";

fn as_identity(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

fn started(args: &[&str]) -> Actions {
    NewNode {
        process: Some(ProcessBinary::Rust),
        node_identity_seed: Some(1),
        start_args: args.iter().map(|arg| Text::from(*arg)).collect(),
        ..Default::default()
    }
    .into()
}

fn users_under(policy: Text) -> Text {
    Text::concat([
        Text::from(r#"type Users @policy(id: ""#),
        policy,
        Text::from(r#"", resource: "users") { name: String }"#),
    ])
}

fn plain_users() -> Actions {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        ..Default::default()
    }
    .into()
}

fn read_users(identity: Option<u64>, expected: serde_json::Value) -> Actions {
    Request {
        request: "query { Users { name } }".into(),
        expected_data: json!({ "Users": expected }),
        common: Common {
            identity_seed: identity,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.cli.document_acp.default")]
fn a_node_started_with_no_flag_protects_a_policy_collection() {
    let actions: Vec<Actions> = vec![
        started(&[]),
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..as_identity(1)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: users_under(Text::reference("policy")),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
        read_users(Some(1), json!([{ "name": "Ada" }])),
        read_users(Some(2), json!([])),
        read_users(None, json!([])),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.document_acp.default")]
fn a_collection_without_a_policy_is_open_on_a_node_started_with_no_flag() {
    let actions: Vec<Actions> = vec![
        started(&[]),
        plain_users(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            common: Common {
                capture: captures([("ada", "/docID")]),
                ..as_identity(1)
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Bob" })),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("ada"),
            doc_map: json!({ "name": "Ada Lovelace" }),
            common: as_identity(2),
            ..Default::default()
        }
        .into(),
        read_users(
            Some(2),
            m::unordered(json!([{ "name": "Ada Lovelace" }, { "name": "Bob" }])),
        ),
        read_users(
            None,
            m::unordered(json!([{ "name": "Ada Lovelace" }, { "name": "Bob" }])),
        ),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.document_acp.none")]
fn a_node_started_without_document_acp_refuses_a_policy_collection() {
    let actions: Vec<Actions> = vec![
        started(&["--document-acp-type", "none"]),
        AddCollection {
            sdl: users_under(Text::from(
                "94eb195c0e459aa79e02a1986c7e731c5015721c18a373f2b2a0ed140a04b454",
            )),
            expected_error: Some(REFUSED.to_owned()),
            ..Default::default()
        }
        .into(),
        plain_users(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            common: as_identity(1),
            ..Default::default()
        }
        .into(),
        read_users(None, json!([{ "name": "Ada" }])),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
