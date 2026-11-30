use integration_test::actions::{
    AddCollection, AddReplicator, Close, DeleteReplicator, GetCollections, ListReplicators,
    NewNode, Parallel, PeerInfo, Start,
};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.remove_add_race")]
fn an_add_that_returns_after_a_removal_stays_in_the_restored_record() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                database_dir: Some("".into()),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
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
            GetCollections {
                filtered: true,
                common: Common {
                    capture: captures([("users", "/collections/0/CollectionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            PeerInfo {
                id_only: true,
                common: Common {
                    capture: captures([("peer", "/peerID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                collections: vec!["Users".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Parallel {
                actions: vec![
                    DeleteReplicator {
                        target: "db1".into(),
                        collections: vec!["Users".into()],
                        common: on("db0"),
                        ..Default::default()
                    }
                    .into(),
                    AddReplicator {
                        target: "db1".into(),
                        collections: vec!["Users".into()],
                        common: on("db0"),
                        ..Default::default()
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                collections: vec!["Users".into()],
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ListReplicators {
                full: true,
                expected_data: json!([{
                    "ID": m::r("peer"),
                    "Addresses": [m::nonempty_string()],
                    "CollectionIDs": [m::r("users")],
                    "Status": 0,
                    "LastStatusChange": m::current_timestamp(),
                }]),
                common: Common {
                    capture: captures([("added_at", "/0/LastStatusChange")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            Close {
                keep_data: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: false,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ListReplicators {
                full: true,
                expected_data: json!([{
                    "ID": m::r("peer"),
                    "Addresses": [m::nonempty_string()],
                    "CollectionIDs": [m::r("users")],
                    "Status": 0,
                    "LastStatusChange": m::r("added_at"),
                }]),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}
