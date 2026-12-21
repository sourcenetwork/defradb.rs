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
    /// Every step of op `op` succeeds rather than failing with Go's error.
    ExpectSuccess { op: &'static str },
    /// Every expected `ViewStorage` of a step of op `op` is `storage`.
    ViewStorage {
        op: &'static str,
        storage: &'static str,
    },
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

const INDEX_SPEEDUP: &[Edit] = &[Edit::BenchmarkFactor { factor: 1 }];

const INDEX_SPEEDUP_REASON: &str = "Go requires the indexed query to run at least twice as fast. \
     defradb.rs compiles the non-indexed filter, so at 500 documents both queries cost little more \
     than a request does, and the test requires the indexed query to be faster.";

const DEMATERIALIZE_WITH_DATA: &[Edit] = &[Edit::ExpectSuccess { op: "schema.patch" }];

const DEMATERIALIZE_WITH_DATA_REASON: &str = "Go refuses to dematerialize a view that holds data \
     until it is truncated; defradb.rs changes a stored view to OnDemand whether or not it holds \
     output and removes the output in the background (defra.view.settings.storage.change).";

const SYNCED_VIEW_STORAGE: &[Edit] = &[Edit::ViewStorage {
    op: "collection.listFiltered",
    storage: "Materialized",
}];

const SYNCED_VIEW_STORAGE_REASON: &str = "Go stores a view version received over P2P as not \
     materialized; defradb.rs gives it the settings of the version active on the receiving node, \
     or the defaults, Materialized, for a first version (defra.view.settings.local).";

const ENTRIES: &[(&str, &[Edit], &str)] = &[
    (
        "collection_version.updates.replace.col-version-update-replace-is-materialized-given-false-and-view-errors-if-not-truncated",
        DEMATERIALIZE_WITH_DATA,
        DEMATERIALIZE_WITH_DATA_REASON,
    ),
    (
        "net.sync.collection_version.sync-col-version-with-view",
        SYNCED_VIEW_STORAGE,
        SYNCED_VIEW_STORAGE_REASON,
    ),
    (
        "acp.dac.p2p.subscribe_grant_race.acp_p2_p_subscribe_multi_block_doc_non_creator_reads_after_grants_land_remote_dac",
        GRANT_RACE_SIGNING,
        GRANT_RACE_SIGNING_REASON,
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
pub fn apply(id: &str, steps: &mut [Value]) -> Option<&'static str> {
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
        for step in steps.iter_mut() {
            edit_step(edit, step);
        }
    }
    Some(reason)
}

fn has_op(step: &Value, op: &str) -> bool {
    step.get("op").and_then(Value::as_str) == Some(op)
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
        Edit::ViewStorage {
            op: target,
            storage,
        } if op == *target => {
            if let Some(expect) = map.get_mut("expect") {
                view_storage(expect, storage);
            }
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

fn view_storage(value: &mut Value, storage: &str) {
    match value {
        Value::Object(map) => {
            if let Some(field) = map.get_mut("ViewStorage") {
                *field = Value::String(storage.to_owned());
            }
            for child in map.values_mut() {
                view_storage(child, storage);
            }
        }
        Value::Array(items) => {
            for item in items {
                view_storage(item, storage);
            }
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
