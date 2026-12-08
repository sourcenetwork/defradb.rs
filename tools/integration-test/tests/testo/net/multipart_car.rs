use integration_test::actions::shared::{EventType, Topic};
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, ConnectPeers, GetCollections, NewNode,
    Request, SyncCounters, WaitForPeersEvents,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const FIELD_BYTES: usize = 9 * 1024 * 1024;
const FIELDS: [&str; 7] = ["a", "b", "c", "d", "e", "f", "g"];

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.p2p.car_reply_budget")]
fn a_document_above_one_car_reply_budget_replicates() {
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["sender", "receiver"] {
        actions.extend([
            NewNode { network: true, common: on(node), ..Default::default() }.into(),
            AddCollection {
                sdl: "type Large { marker: Int a: String b: String c: String d: String e: String f: String g: String }".into(),
                common: on(node),
                ..Default::default()
            }.into(),
            AddCollectionSubscription {
                collections: vec!["Large".into()],
                common: on(node),
                ..Default::default()
            }.into(),
        ]);
    }

    let values = FIELDS
        .iter()
        .map(|name| format!("{name}: \"{}\"", name.repeat(FIELD_BYTES)))
        .collect::<Vec<_>>()
        .join(", ");
    let filters = FIELDS
        .iter()
        .map(|name| format!("{name}: {{_eq: \"{}\"}}", name.repeat(FIELD_BYTES)))
        .collect::<Vec<_>>()
        .join(", ");
    actions.extend([
        GetCollections {
            collection_name: Some("Large".into()),
            filtered: true,
            common: Common {
                capture: captures([("collection", "/collections/0/CollectionID")]),
                ..on("sender")
            },
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("receiver"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "sender".into(),
            common: on("receiver"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            topics: Some(vec![Topic {
                topic: Text::reference("collection"),
                peers: vec!["sender".into()],
            }]),
            event_type: Some(EventType::Joined),
            millis: Some(10_000),
            common: on("receiver"),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!(
                "mutation {{ add_Large(input: [{{marker: 42, {values}}}]) {{ marker }} }}"
            )
            .into(),
            expected_data: json!({"add_Large": [{"marker": 42}]}),
            common: on("sender"),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ Large(filter: {{{filters}}}) {{ marker }} }}").into(),
            expected_data: json!({"Large": [{"marker": 42}]}),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(60_000),
                    ..Default::default()
                }),
                ..on("receiver")
            },
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [("car_requested_cids".into(), 2)].into(),
            common: on("sender"),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_most: [("peer_fetches/0/fetches".into(), 2)].into(),
            common: on("receiver"),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [(
                "peer_fetches/0/bytes".into(),
                (FIELDS.len() * FIELD_BYTES) as u64,
            )]
            .into(),
            common: on("receiver"),
            ..Default::default()
        }
        .into(),
        SyncCounters {
            at_least: [(
                "car_served_bytes".into(),
                (FIELDS.len() * FIELD_BYTES) as u64,
            )]
            .into(),
            common: on("sender"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        // Go HTTP cannot read the Rust sync counters, and the CLI client
        // passes the 63 MiB query as one process argument, which exceeds the
        // operating system's argument limit.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        // Indexing every field makes the 9 MiB field an index key, past the
        // store's 8 MiB key limit.
        multiplier_excludes: &["secondary-index"],
        ..TestCase::from_actions(actions)
    }
    .execute();
}
