use serde_json::{json, Value};

use super::*;

fn names(count: usize) -> Vec<String> {
    (0..count).map(|number| format!("item{number}")).collect()
}

fn longest(operation: Value) -> usize {
    serde_json::from_value::<Operation>(operation)
        .expect("a well-formed operation")
        .longest_list()
}

fn relationship(number: usize) -> Value {
    json!({
        "collection": "Users",
        "doc_id": format!("doc{number}"),
        "relation": "reader",
        "target_actor": "did:key:z",
    })
}

fn node_relationship(number: usize) -> Value {
    json!({ "Relation": "admin", "TargetActor": format!("did:key:z{number}") })
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.list")]
fn every_operation_that_takes_a_list_from_the_peer_counts_it() {
    let cases = [
        (
            json!({"PatchCollections": {"patch": names(7)}}),
            7,
            "the operations of a patch",
        ),
        (
            json!({"PatchCollections": {"patch": json!(names(5)).to_string()}}),
            5,
            "the operations of a patch sent as text",
        ),
        (
            json!({"PurgeDocuments": {"name": "Users", "doc_ids": names(6)}}),
            6,
            "purged documents",
        ),
        (
            json!({"DeleteCollectionVersions": {"version_ids": names(4)}}),
            4,
            "deleted versions",
        ),
        (
            json!({"DeleteCollections": {"names": names(3)}}),
            3,
            "deleted collections",
        ),
        (
            json!({"RefreshViews": {"names": names(8)}}),
            8,
            "refreshed views",
        ),
        (
            json!({"GcDownsampleHistories": {"names": names(9)}}),
            9,
            "downsampled histories",
        ),
        (
            json!({"CreateIndex": {"collection": "Users", "index": {
                "Fields": (0..4).map(|n| json!({"Name": format!("f{n}")})).collect::<Vec<_>>()
            }}}),
            4,
            "an index's fields",
        ),
        (
            json!({"Access": {"AddDocRelationships": (0..5).map(relationship).collect::<Vec<_>>()}}),
            5,
            "document relationships",
        ),
        (
            json!({"Access": {"AddNodeRelationships": (0..3).map(node_relationship).collect::<Vec<_>>()}}),
            3,
            "node relationships",
        ),
        (
            json!({"Access": {"OwnDocuments": {"collection": "Users", "doc_ids": names(6)}}}),
            6,
            "owned documents",
        ),
        (
            json!({"Network": {"Connect": {"addresses": names(7)}}}),
            7,
            "addresses to connect",
        ),
        (
            json!({"Network": {"Disconnect": {"addresses": names(2)}}}),
            2,
            "addresses to disconnect",
        ),
        (
            json!({"Network": {"AddReplicator": {
                "addresses": names(1), "collections": names(9),
                "filters": {"Users": {}}, "explicit_replay_capabilities": [],
            }}}),
            9,
            "a replicator's collections",
        ),
        (
            json!({"Network": {"DeleteReplicator": {"id": "p", "collections": names(5)}}}),
            5,
            "a deleted replicator's collections",
        ),
        (
            json!({"Network": {"AddP2pCollections": {"names": names(4)}}}),
            4,
            "P2P collections",
        ),
        (
            json!({"Network": {"DeleteP2pCollections": {"names": names(3)}}}),
            3,
            "removed P2P collections",
        ),
        (
            json!({"Network": {"SyncCollectionVersions": {"version_ids": names(8)}}}),
            8,
            "versions to sync",
        ),
        (
            json!({"Network": {"AddP2pDocuments": {"doc_ids": names(2)}}}),
            2,
            "P2P documents",
        ),
        (
            json!({"Network": {"DeleteP2pDocuments": {"doc_ids": names(6)}}}),
            6,
            "removed P2P documents",
        ),
        (
            json!({"Network": {"SyncDocuments": {"collection": "Users", "doc_ids": names(7)}}}),
            7,
            "documents to sync",
        ),
        (
            json!({"Node": {"VerifyBatch": {
                "sig_type": "ed25519", "identity": "i", "value": "", "merkle_root": "",
                "cid_count": 3, "cids": names(3),
            }}}),
            3,
            "a batch's CIDs",
        ),
    ];
    for (operation, expected, what) in cases {
        assert_eq!(longest(operation), expected, "{what}");
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.list")]
fn a_list_of_a_stream_call_is_counted_too() {
    let export = |collections, parents| {
        StreamOperation::BackupExport(crate::rpc::BackupExportRequest {
            collections: names(collections),
            parents: names(parents),
            ..Default::default()
        })
    };
    assert_eq!(export(3, 1).longest_list(), 3);
    assert_eq!(export(1, 5).longest_list(), 5);
    assert_eq!(StreamOperation::BackupExportChain.longest_list(), 0);
}

#[test]
fn what_is_no_list_counts_nothing_and_the_longest_of_several_counts() {
    assert_eq!(longest(json!("ListLenses")), 0);
    assert_eq!(
        longest(json!({"PatchCollections": {"patch": "not json"}})),
        0
    );
    assert_eq!(
        longest(json!({"Network": {"AddReplicator": {
            "addresses": names(2), "collections": names(5),
            "filters": {"A": {}, "B": {}, "C": {}}, "explicit_replay_capabilities": [],
        }}})),
        5
    );
}
