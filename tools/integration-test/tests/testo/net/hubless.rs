use integration_test::actions::{
    AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers, NewNode, Request,
    SubscriptionRequest, Wait, WaitForPeersEvents, WaitForSync,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.net.pinc.hubless")]
fn a_collection_subscription_delivers_a_peer_write_without_a_hub() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                without_hub: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                without_hub: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Ada"})),
                common: Common {
                    retry: true,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({"Users": [{"name": "Ada"}]}),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.pinc.hubless")]
fn a_direct_peer_gets_an_encrypted_documents_key_without_a_hub() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                kms: true,
                without_hub: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                kms: true,
                without_hub: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String age: Int }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String age: Int }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "sub0".into(),
                request: Some("subscription { Users { age } }".into()),
                expected_count: Some(1),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "John", "age": 21})),
                is_doc_encrypted: Some(true),
                encrypted_fields: Some(vec![]),
                common: Common {
                    retry: true,
                    capture: captures([("doc", "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_id: Some(Text::reference("doc")),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "sub0".into(),
                expected_data: json!({"events": [{"data": {"Users": [{"age": 21}]}}]}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.pinc.hubless")]
fn an_unsubscribed_collection_is_not_delivered_without_a_hub() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                without_hub: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                without_hub: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Books { title: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Books { title: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Books".into(),
                doc_map: Some(json!({"title": "Not subscribed"})),
                common: Common {
                    retry: true,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            Wait {
                millis: Some(100),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Ada"})),
                common: Common {
                    retry: true,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({"Users": [{"name": "Ada"}]}),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Books { title } }".into(),
                expected_data: json!({"Books": []}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        ..Default::default()
    }
    .execute();
}
