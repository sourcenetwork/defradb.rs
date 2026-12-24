//! Go scenarios that defradb.rs runs with a step changed, by scenario ID: the
//! edits and the reason each generated test carries. A deviation keeps what
//! the scenario checks and changes only a value Go's harness supplies that
//! cannot hold on defradb.rs. Generation applies the edits, and the round trip
//! applies them to the corpus scenario before it compares.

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
    /// Every `explainScan` matcher expects scan metric `metric` above zero
    /// rather than Go's exact count.
    PositiveScanMetric { metric: &'static str },
    /// Every `query.benchmarkIndex` step expects the indexed query to beat the
    /// base one by `factor` rather than Go's factor.
    BenchmarkFactor { factor: u64 },
    /// Every `dac.addPolicy` step's policy names `share` and `decrypt` on each
    /// resource that names `read`, with `read`'s expression
    /// (`super::required_permissions`).
    RequiredPermissions,
    /// Every introspected list of a collection type's fields that names
    /// `_deleted` also names `_creator`, a `String`, just before it.
    CreatorField,
    /// A `dac.deleteActorRelationship` step whose caller is its target, of a
    /// relation other than `owner`, expecting an error, finds and deletes
    /// the relationship; every later `dac.addActorRelationship` step by that
    /// caller expecting data is refused, and the `peer.awaitUpdate` right
    /// after it, which waits for the grant's update, is dropped.
    SelfDelete,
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

const INDEX_SPEEDUP: &[Edit] = &[Edit::BenchmarkFactor { factor: 1 }];

const INDEX_SPEEDUP_REASON: &str = "Go requires the indexed query to run at least twice as fast. \
     defradb.rs compiles the non-indexed filter, so at 500 documents both queries cost little more \
     than a request does, and the test requires the indexed query to be faster.";

const ENTRIES: &[(&str, &[Edit], &str)] = &[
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

const REQUIRED_PERMISSIONS: &[Edit] = &[Edit::RequiredPermissions];

const REQUIRED_PERMISSIONS_REASON: &str = "DefraDB requires `share`, `decrypt` and `finalize` of \
     a document resource, which Go does not have; each resource that names `read` names `share` \
     and `decrypt` with `read`'s expression and `finalize` with none, which keeps what the policy \
     meant.";

/// Deviations of every scenario that runs a step of the op, whatever its ID.
const BY_OP: &[(&str, &[Edit], &str)] = &[
    ("query.benchmarkIndex", INDEX_SPEEDUP, INDEX_SPEEDUP_REASON),
    (
        "dac.addPolicy",
        REQUIRED_PERMISSIONS,
        REQUIRED_PERMISSIONS_REASON,
    ),
];

const CREATOR_FIELD: &[Edit] = &[Edit::CreatorField];

const CREATOR_FIELD_REASON: &str = "defradb.rs adds the `_creator` system field to every \
     collection type (`defra.query.simple.creator`), so an introspected field list names it before \
     `_deleted`.";

const SELF_DELETE: &[Edit] = &[Edit::SelfDelete];

const SELF_DELETE_REASON: &str = "a subject may always delete a relationship naming itself \
     (`defra.acp.relationship_collection.leave`), so its delete of one it neither owns nor manages \
     succeeds and its later grants are refused; Go refuses the delete.";

/// Deviations of every scenario whose steps they change.
const ALWAYS: &[(&[Edit], &str)] = &[
    (CREATOR_FIELD, CREATOR_FIELD_REASON),
    (SELF_DELETE, SELF_DELETE_REASON),
];

/// Applies the deviation of scenario `id`, then that of every op its `steps`
/// run, to `steps`, the corpus steps in wire form, and returns the reason of
/// each that changed them; none, and `steps` untouched, when there is none.
pub fn apply(id: &str, steps: &mut Vec<Value>) -> Vec<&'static str> {
    let by_id = ENTRIES
        .iter()
        .filter(|(entry, _, _)| *entry == id)
        .map(|(_, edits, reason)| (*edits, *reason));
    let by_op: Vec<_> = BY_OP
        .iter()
        .filter(|(op, _, _)| steps.iter().any(|step| has_op(step, op)))
        .map(|(_, edits, reason)| (*edits, *reason))
        .collect();
    let mut reasons = Vec::new();
    for (edits, reason) in by_id.chain(by_op).chain(ALWAYS.iter().copied()) {
        let before = steps.clone();
        if edits.iter().any(|edit| matches!(edit, Edit::SelfDelete)) {
            self_delete(steps);
        }
        for edit in edits {
            for step in steps.iter_mut() {
                edit_step(edit, step);
            }
        }
        if *steps != before {
            reasons.push(reason);
        }
    }
    reasons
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
    if let Edit::CreatorField = edit {
        creator_field(step);
        return;
    }
    if let Edit::RequiredPermissions = edit {
        if has_op(step, "dac.addPolicy") {
            if let Some(Value::String(policy)) = step.pointer_mut("/args/policy") {
                *policy = super::required_permissions::add(policy);
            }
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

fn self_delete(steps: &mut Vec<Value>) {
    let mut left: Vec<Value> = Vec::new();
    let mut refused: Vec<usize> = Vec::new();
    for (at, step) in steps.iter_mut().enumerate() {
        let op = step
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let Some(map) = step.as_object_mut() else {
            continue;
        };
        let caller = map
            .get("args")
            .and_then(|args| args.get("identitySeed"))
            .cloned();
        match op.as_str() {
            "dac.deleteActorRelationship" => {
                let args = map.get("args");
                let target = args.and_then(|args| args.get("targetIdentitySeed"));
                let relation = args
                    .and_then(|args| args.get("relation"))
                    .and_then(Value::as_str);
                if caller.is_some()
                    && target == caller.as_ref()
                    && relation != Some("owner")
                    && map.contains_key("expectError")
                {
                    map.shift_remove("expectError");
                    map.insert(
                        "expect".to_owned(),
                        serde_json::json!({ "recordFound": true }),
                    );
                    left.extend(caller);
                }
            }
            "dac.addActorRelationship"
                if caller.as_ref().is_some_and(|caller| left.contains(caller))
                    && map.contains_key("expect") =>
            {
                map.shift_remove("expect");
                map.insert(
                    "expectError".to_owned(),
                    Value::String("failed to add document actor relationship with acp".to_owned()),
                );
                refused.push(at);
            }
            _ => {}
        }
    }
    for at in refused.into_iter().rev() {
        let next = steps
            .get(at + 1)
            .and_then(|step| step.get("op"))
            .and_then(Value::as_str);
        if next == Some("peer.awaitUpdate") {
            steps.remove(at + 1);
        }
    }
}

fn creator_field(value: &mut Value) {
    match value {
        Value::Object(map) => map.values_mut().for_each(creator_field),
        Value::Array(items) => {
            items.iter_mut().for_each(creator_field);
            let deleted = serde_json::json!({
                "name": "_deleted",
                "type": { "kind": "SCALAR", "name": "Boolean", "ofType": null },
            });
            let named = |items: &[Value], name: &str| {
                items
                    .iter()
                    .any(|item| item.get("name").and_then(Value::as_str) == Some(name))
            };
            if named(items, "_creator") || !named(items, "_docID") {
                return;
            }
            if let Some(at) = items.iter().position(|item| *item == deleted) {
                items.insert(
                    at,
                    serde_json::json!({
                        "name": "_creator",
                        "type": { "kind": "SCALAR", "name": "String", "ofType": null },
                    }),
                );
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
) -> (Vec<integration_test::export::WireStep>, Vec<&'static str>) {
    let mut wire: Vec<Value> = steps
        .iter()
        .map(|step| serde_json::to_value(step).expect("a step serializes"))
        .collect();
    let reasons = apply(id, &mut wire);
    let steps = wire
        .into_iter()
        .map(|step| serde_json::from_value(step).expect("an edited step parses"))
        .collect();
    (steps, reasons)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::apply;

    fn introspection(fields: serde_json::Value) -> serde_json::Value {
        json!({
            "op": "query.request",
            "args": { "expectedData": { "__type": { "name": "Users", "fields": fields } } },
        })
    }

    #[test]
    fn a_collection_field_list_names_creator_before_deleted() {
        let boolean = json!({ "kind": "SCALAR", "name": "Boolean", "ofType": null });
        let id = json!({ "kind": "SCALAR", "name": "ID", "ofType": null });
        let string = json!({ "kind": "SCALAR", "name": "String", "ofType": null });
        let mut steps = vec![introspection(json!([
            { "name": "_deleted", "type": boolean },
            { "name": "_docID", "type": id },
        ]))];
        let reasons = apply("query.simple.any", &mut steps);
        assert_eq!(reasons.len(), 1);
        assert_eq!(
            steps,
            vec![introspection(json!([
                { "name": "_creator", "type": string },
                { "name": "_deleted", "type": boolean },
                { "name": "_docID", "type": id },
            ]))]
        );
        assert!(apply("query.simple.any", &mut steps).is_empty());
    }

    #[test]
    fn a_subjects_own_delete_succeeds_and_its_later_grants_are_refused() {
        let delete = |relation: &str| {
            json!({
                "op": "dac.deleteActorRelationship",
                "args": { "identitySeed": 2, "targetIdentitySeed": 2, "relation": relation },
                "expectError": "failed to delete document actor relationship with acp",
            })
        };
        let add = json!({
            "op": "dac.addActorRelationship",
            "args": { "identitySeed": 2, "targetIdentitySeed": 3, "relation": "reader" },
            "expect": { "existedAlready": false },
        });
        let wait = json!({ "op": "peer.awaitUpdate", "args": {} });
        let mut steps = vec![delete("admin"), add.clone(), wait];
        assert_eq!(apply("acp.any", &mut steps).len(), 1);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["expect"], json!({ "recordFound": true }));
        assert!(steps[0].get("expectError").is_none());
        assert_eq!(
            steps[1]["expectError"],
            json!("failed to add document actor relationship with acp")
        );
        let mut owner = vec![delete("owner"), add];
        assert!(apply("acp.any", &mut owner).is_empty());
    }

    #[test]
    fn a_list_without_doc_id_is_left_alone() {
        let boolean = json!({ "kind": "SCALAR", "name": "Boolean", "ofType": null });
        let mut steps = vec![introspection(
            json!([{ "name": "_deleted", "type": boolean }]),
        )];
        assert!(apply("query.simple.any", &mut steps).is_empty());
    }
}
