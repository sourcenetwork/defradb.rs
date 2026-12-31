use integration_test::actions::{
    Actions, AddCollection, AddDoc, ConnectPeers, NewNode, PatchCollection, Request, StageDocSync,
    SyncDocs,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn remerge(complete: bool, id: &'static str) {
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["receiver", "sender"] {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type Users { name: String } type Orders { name: String }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name": "before"})),
            common: Common {
                capture: captures([("before", "/docID")]),
                ..on("sender")
            },
            ..Default::default()
        }
        .into(),
    );
    for node in ["receiver", "sender"] {
        actions.push(
            PatchCollection {
                patch:
                    r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#
                        .into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    for (collection, name) in [("Users", "after"), ("Orders", "order")] {
        actions.push(
            AddDoc {
                collection: collection.into(),
                doc_map: Some(json!({"name": name})),
                common: Common {
                    capture: captures([(name, "/docID")]),
                    ..on("sender")
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for name in ["before", "after", "order"] {
        actions.push(
            StageDocSync {
                source: "sender".into(),
                doc_id: Text::reference(name),
                complete,
                common: on("receiver"),
            }
            .into(),
        );
    }
    actions.push(
        ConnectPeers {
            target: "sender".into(),
            common: on("receiver"),
            ..Default::default()
        }
        .into(),
    );
    for (collection, names) in [
        ("Users", vec!["before", "after"]),
        ("Orders", vec!["order"]),
    ] {
        actions.push(
            SyncDocs {
                collection: collection.into(),
                doc_ids: names.into_iter().map(Text::reference).collect(),
                concurrency: 1,
                within_millis: Some(2_500),
                common: on("receiver"),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(Request {
        request: "query { Users(order: {name: ASC}) { name } Orders { name } }".into(),
        expected_data: json!({"Users":[{"name":"after"},{"name":"before"}],"Orders":[{"name":"order"}]}),
        common: on("receiver"), ..Default::default()
    }.into());
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.sync.documents_remerge_collection")]
fn schema_patch_remerge_with_complete_dags() {
    remerge(true, integration_test::scenario_id!());
}

#[test]
#[mantra_macros::req_test("defra.net.sync.documents_remerge_collection")]
fn schema_patch_remerge_with_incomplete_dags() {
    remerge(false, integration_test::scenario_id!());
}
