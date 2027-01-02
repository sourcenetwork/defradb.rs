//! Go scenarios that defradb.rs runs with a step changed, by scenario ID: the
//! edits and the reason each generated test carries. A deviation keeps what
//! the scenario checks and changes only a value Go's harness supplies, or a
//! behaviour defradb.rs deliberately changes, that cannot hold on defradb.rs.
//! Generation applies the edits, and the round trip applies them to the
//! corpus scenario before it compares. Both first spell Go's view
//! materialization as defradb.rs does (`view_settings`).

use serde_json::Value;

/// One change to a scenario's steps, in the corpus's wire form.
enum Edit {
    /// Every step of op `op` also captures its result at `pointer` as `name`.
    Capture {
        op: &'static str,
        name: &'static str,
        pointer: &'static str,
    },
    /// Every step of op `op` verifies the block captured as `name`.
    BlockRef {
        op: &'static str,
        name: &'static str,
    },
    /// Every verify step whose signer is client seed `seed` verifies against
    /// node `node`'s signing key instead.
    SignerNode { seed: u64, node: &'static str },
    /// Node `node` signs the documents it writes.
    SigningNode { node: &'static str },
    /// Every `explainScan` matcher expects scan metric `metric` above zero
    /// rather than Go's exact count.
    PositiveScanMetric { metric: &'static str },
    /// Every `query.benchmarkIndex` step expects the indexed query to beat the
    /// base one by `factor` rather than Go's factor.
    BenchmarkFactor { factor: u64 },
    /// Before the `peer.awaitMerge` for `block_ref` on `merge_node`, grant that
    /// node's identity reader access to the awaited document.
    GrantReadBeforeMerge {
        merge_node: &'static str,
        block_ref: &'static str,
        request_node: &'static str,
        request_seed: u64,
        collection: &'static str,
    },
    /// Every step of op `op` succeeds rather than failing with Go's error.
    ExpectSuccess { op: &'static str },
}

const BRANCHABLE: &[Edit] = &[
    Edit::Capture {
        op: "peer.awaitUpdates",
        name: "collectionHead",
        pointer: "/cids/1",
    },
    Edit::BlockRef {
        op: "signature.verifySeed",
        name: "collectionHead",
    },
];

const BRANCHABLE_REASON: &str =
    "Go verifies the literal CID of its collection-level block, which Go's \
     key signed under Go's policy ID, so no defradb.rs node can write it; the test verifies the \
     collection-level block the sync reports instead.";

const NODE_SIGNER: &[Edit] = &[Edit::SignerNode {
    seed: 0,
    node: "db",
}];

const NODE_SIGNER_REASON: &str = "Go's signer is NodeIdentity(0), the node's own key, which the \
     corpus wrote as client identity 0; the test verifies against node db's signing key.";

const VECTOR_INDEX_FETCHES: &[Edit] = &[Edit::PositiveScanMetric {
    metric: "indexFetches",
}];

const VECTOR_INDEX_FETCHES_REASON: &str = "Go reports a routed vector search as one index fetch; \
     defradb.rs counts the index entries the search reads, which depends on the graph, so the test \
     expects a positive count, which Go's 1 also meets.";

const GRANT_RACE_SIGNING: &[Edit] = &[Edit::SigningNode { node: "db0" }];

const GRANT_RACE_SIGNING_REASON: &str = "The source node signs the protected document's updates. \
     Go writes them unsigned, whereas defradb.rs refuses an unsigned update to a registered \
     protected document; the scenario still checks that a non-creator reads the multi-block \
     document once the grant race settles.";

const REMOTE_DAC_PEER_READ: &[Edit] = &[Edit::GrantReadBeforeMerge {
    merge_node: "db1",
    block_ref: "head0",
    request_node: "db0",
    request_seed: 2,
    collection: "Users",
}];

const REMOTE_DAC_PEER_READ_REASON: &str = "Go lets a registered replicator receive a protected \
     document without checking the read policy; defradb.rs withholds it until the peer identity \
     is a reader, so the scenario grants the target node access before the sync it checks.";

const INDEX_SPEEDUP: &[Edit] = &[Edit::BenchmarkFactor { factor: 1 }];

const INDEX_SPEEDUP_REASON: &str = "Go requires the indexed query to run at least twice as fast. \
     defradb.rs compiles the non-indexed filter, so at 500 documents both queries cost little more \
     than a request does, and the test requires the indexed query to be faster.";

const DEMATERIALIZE_WITH_DATA: &[Edit] = &[Edit::ExpectSuccess { op: "schema.patch" }];

const DEMATERIALIZE_WITH_DATA_REASON: &str = "Go refuses to dematerialize a view that holds data \
     until it is truncated; defradb.rs changes a stored view to OnDemand whether or not it holds \
     output and removes the output in the background (defra.view.settings.storage.change).";

const ENTRIES: &[(&str, &[Edit], &str)] = &[
    (
        "collection_version.updates.replace.col-version-update-replace-is-materialized-given-false-and-view-errors-if-not-truncated",
        DEMATERIALIZE_WITH_DATA,
        DEMATERIALIZE_WITH_DATA_REASON,
    ),
    (
        "acp.dac.p2p.subscribe_grant_race.acp_p2_p_subscribe_multi_block_doc_non_creator_reads_after_grants_land_remote_dac",
        GRANT_RACE_SIGNING,
        GRANT_RACE_SIGNING_REASON,
    ),
    (
        "acp.dac.p2p.delete.acp_p2_p_delete_private_documents_on_different_nodes_remote_dac",
        REMOTE_DAC_PEER_READ,
        REMOTE_DAC_PEER_READ_REASON,
    ),
    (
        "acp.dac.p2p.replicator.acp_p2_p_one_to_one_replicator_with_permissioned_collection_remote_dac",
        REMOTE_DAC_PEER_READ,
        REMOTE_DAC_PEER_READ_REASON,
    ),
    (
        "acp.dac.p2p.replicator_with_doc_actor_relationship.acp_p2_p_replicator_with_permissioned_collection_add_doc_actor_relationship_remote_dac",
        REMOTE_DAC_PEER_READ,
        REMOTE_DAC_PEER_READ_REASON,
    ),
    (
        "acp.dac.p2p.update.acp_p2_p_update_private_documents_on_different_nodes_remote_dac",
        REMOTE_DAC_PEER_READ,
        REMOTE_DAC_PEER_READ_REASON,
    ),
    (
        "query.simple.query-simple-with-similarity-on-vector-index-returns-k-nearest",
        VECTOR_INDEX_FETCHES,
        VECTOR_INDEX_FETCHES_REASON,
    ),
    (
        "signature.signature-acp-with-branchable-collection-if-has-collection-access-validate-signature",
        BRANCHABLE,
        BRANCHABLE_REASON,
    ),
    (
        "signature.signature-acp-with-branchable-collection-if-has-no-collection-access-should-error",
        BRANCHABLE,
        BRANCHABLE_REASON,
    ),
    (
        "acp.nac.nac-gates-verify-signature-authorized-identity-allow-access",
        NODE_SIGNER,
        NODE_SIGNER_REASON,
    ),
    (
        "acp.nac.relation_admin.nac-admin-relation-can-verify-signature",
        NODE_SIGNER,
        NODE_SIGNER_REASON,
    ),
];

/// Deviations of every scenario that runs a step of the op, whatever its ID.
const BY_OP: &[(&str, &[Edit], &str)] =
    &[("query.benchmarkIndex", INDEX_SPEEDUP, INDEX_SPEEDUP_REASON)];

/// Spells Go's view materialization in `steps`, the corpus steps in wire form,
/// as defradb.rs does, then applies the deviation of scenario `id`, or of an
/// op its `steps` run, and returns its reason; `None` when there is none.
pub fn apply(id: &str, steps: &mut Vec<Value>) -> Option<&'static str> {
    super::view_settings::translate(steps);
    let (_, edits, reason) = ENTRIES
        .iter()
        .find(|(entry, _, _)| *entry == id)
        .or_else(|| {
            BY_OP
                .iter()
                .find(|(op, _, _)| steps.iter().any(|step| has_op(step, op)))
        })?;
    for edit in *edits {
        if let Edit::GrantReadBeforeMerge {
            merge_node,
            block_ref,
            request_node,
            request_seed,
            collection,
        } = edit
        {
            grant_read_before_merge(
                steps,
                merge_node,
                block_ref,
                request_node,
                *request_seed,
                collection,
            );
            continue;
        }
        for step in steps.iter_mut() {
            edit_step(edit, step);
        }
    }
    Some(reason)
}

fn has_op(step: &Value, op: &str) -> bool {
    step.get("op").and_then(Value::as_str) == Some(op)
}

fn grant_read_before_merge(
    steps: &mut Vec<Value>,
    merge_node: &str,
    block_ref: &str,
    request_node: &str,
    request_seed: u64,
    collection: &str,
) {
    let Some(index) = steps.iter().position(|step| {
        has_op(step, "peer.awaitMerge")
            && step
                .get("args")
                .and_then(Value::as_object)
                .is_some_and(|args| {
                    args.get("node").and_then(Value::as_str) == Some(merge_node)
                        && args
                            .get("blockCID")
                            .and_then(|cid| cid.get("$ref"))
                            .and_then(Value::as_str)
                            == Some(block_ref)
                })
    }) else {
        return;
    };
    let Some(doc_id) = steps[index]
        .get("args")
        .and_then(|args| args.get("docID"))
        .cloned()
    else {
        return;
    };
    const CAPTURE: &str = "readGrantHead";
    let await_update = serde_json::json!({
        "op": "peer.awaitUpdate",
        "args": {
            "node": request_node,
            "docID": doc_id.clone(),
        },
        "capture": { "readGrantHead": "/cid" },
    });
    steps.insert(
        index,
        serde_json::json!({
            "op": "dac.addActorRelationship",
            "args": {
                "collection": collection,
                "docID": doc_id,
                "relation": "reader",
                "targetIdentityNode": merge_node,
                "node": request_node,
                "identitySeed": request_seed,
            },
            "expect": { "existedAlready": false },
        }),
    );
    steps.insert(index + 1, await_update);
    if let Some(Value::String(reference)) = steps[index + 2]
        .get_mut("args")
        .and_then(|args| args.get_mut("blockCID"))
        .and_then(|cid| cid.get_mut("$ref"))
    {
        *reference = CAPTURE.to_owned();
    }
}

fn edit_step(edit: &Edit, step: &mut Value) {
    if let Edit::PositiveScanMetric { metric } = edit {
        positive_scan_metric(step, metric);
        return;
    }
    if let Edit::BenchmarkFactor { factor } = edit {
        if has_op(step, "query.benchmarkIndex") {
            benchmark_factor(step, *factor);
        }
        return;
    }
    let Some(map) = step.as_object_mut() else {
        return;
    };
    let op = map.get("op").and_then(Value::as_str).unwrap_or_default();
    match edit {
        Edit::Capture {
            op: target,
            name,
            pointer,
        } if op == *target => {
            let capture = map
                .entry("capture")
                .or_insert_with(|| Value::Object(Default::default()));
            if let Some(capture) = capture.as_object_mut() {
                capture.insert((*name).to_owned(), Value::String((*pointer).to_owned()));
            }
        }
        Edit::BlockRef { op: target, name } if op == *target => {
            if let Some(args) = map.get_mut("args").and_then(Value::as_object_mut) {
                args.insert("blockCID".to_owned(), serde_json::json!({ "$ref": name }));
            }
        }
        Edit::SignerNode { seed, node } if op == "signature.verifySeed" => {
            let Some(args) = map.get_mut("args").and_then(Value::as_object_mut) else {
                return;
            };
            if args.get("signerSeed").and_then(Value::as_u64) != Some(*seed) {
                return;
            }
            args.shift_remove("signerSeed");
            args.insert("signerNode".to_owned(), Value::String((*node).to_owned()));
            map.insert(
                "op".to_owned(),
                Value::String("signature.verify".to_owned()),
            );
        }
        Edit::ExpectSuccess { op: target } if op == *target => {
            map.remove("expectError");
        }
        Edit::SigningNode { node } if op.starts_with("node.open") => {
            if map.get("node").and_then(Value::as_str) != Some(*node) {
                return;
            }
            map.insert(
                "op".to_owned(),
                Value::String("node.openP2PSigning".to_owned()),
            );
            map.remove("network");
            map.remove("enableSigning");
        }
        _ => {}
    }
}

fn positive_scan_metric(value: &mut Value, metric: &str) {
    match value {
        Value::Object(map) => {
            if map.get("$match").and_then(Value::as_str) == Some("explainScan") {
                if let Some(count) = map
                    .get_mut("metrics")
                    .and_then(Value::as_object_mut)
                    .and_then(|metrics| metrics.get_mut(metric))
                {
                    *count = serde_json::json!({ "$match": "positive" });
                }
                return;
            }
            for child in map.values_mut() {
                positive_scan_metric(child, metric);
            }
        }
        Value::Array(items) => {
            for item in items {
                positive_scan_metric(item, metric);
            }
        }
        _ => {}
    }
}

fn benchmark_factor(value: &mut Value, factor: u64) {
    match value {
        Value::Object(map) => {
            if map.contains_key("factor") && map.contains_key("repetitions") {
                map.insert("factor".to_owned(), serde_json::json!(factor));
            }
            for child in map.values_mut() {
                benchmark_factor(child, factor);
            }
        }
        Value::Array(items) => {
            for item in items {
                benchmark_factor(item, factor);
            }
        }
        _ => {}
    }
}

/// [`apply`] on the steps of a loaded scenario.
pub fn steps(
    id: &str,
    steps: &[integration_test::export::WireStep],
) -> (
    Vec<integration_test::export::WireStep>,
    Option<&'static str>,
) {
    let mut wire: Vec<Value> = steps
        .iter()
        .map(|step| serde_json::to_value(step).expect("a step serializes"))
        .collect();
    let reason = apply(id, &mut wire);
    let steps = wire
        .into_iter()
        .map(|step| serde_json::from_value(step).expect("an edited step parses"))
        .collect();
    (steps, reason)
}
