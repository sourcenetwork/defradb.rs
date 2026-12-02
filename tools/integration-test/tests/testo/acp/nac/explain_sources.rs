use integration_test::actions::{
    ChangeNACSourcePermission, Close, ExplainNACSubject, Start, TxnBegin, TxnCommit,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go's parity pin has no permission sources and `defra client` neither a
/// source nor an explain command.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

fn owner() -> Common {
    Common {
        identity_seed: Some(1),
        ..Default::default()
    }
}

/// An edge of `delete-document`'s source graph staged by the owner in
/// transaction 0: `source` under `parent`, or actor 2 when `source` is unset.
fn edge(parent: Option<&str>, source: Option<&str>) -> ChangeNACSourcePermission {
    ChangeNACSourcePermission {
        txn: 0,
        permission: "delete-document".into(),
        parent_source: parent.map(Into::into),
        source: source.map(Into::into),
        target_identity_seed: source.is_none().then_some(2),
        expected_data: json!({ "changed": true }),
        common: owner(),
        ..Default::default()
    }
}

fn via_source(path: &[&str]) -> serde_json::Value {
    json!({ "permission": "delete-document", "via": { "kind": "source", "path": path } })
}

#[test]
#[mantra_macros::req_test("defra.acp.nac_explain_sources")]
fn explain_lists_each_source_that_grants_the_actor_with_its_shortest_chain() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: owner(),
                ..Default::default()
            }
            .into(),
            TxnBegin {
                common: owner(),
                ..Default::default()
            }
            .into(),
            // Two sibling sources under the node each name actor 2.
            edge(None, Some("beta")).into(),
            edge(Some("beta"), None).into(),
            edge(None, Some("alpha")).into(),
            edge(Some("alpha"), None).into(),
            // `shared` is reached through either sibling in two steps; its
            // one entry takes the smaller chain, through `alpha`, though the
            // store lists `beta` first.
            edge(Some("beta"), Some("shared")).into(),
            edge(Some("alpha"), Some("shared")).into(),
            edge(Some("shared"), None).into(),
            TxnCommit {
                txn: 0,
                common: owner(),
                ..Default::default()
            }
            .into(),
            ExplainNACSubject {
                target_identity_seed: Some(2),
                expected_data: json!([
                    via_source(&["alpha"]),
                    via_source(&["alpha", "shared"]),
                    via_source(&["beta"]),
                ]),
                common: owner(),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
