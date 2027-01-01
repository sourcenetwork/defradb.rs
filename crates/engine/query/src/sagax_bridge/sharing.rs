//! What a node tells its peers about the query shapes it compiled, and what it does with a
//! shape a peer told it.
//!
//! Invariants: only a shape this node ran itself before it was compiled is told; a shape heard
//! from a peer is verified, type-checked and lowered locally and never passed on; the message is
//! one format byte then the plan bytes, and anything else is refused. Modelled by
//! `proofs/tla/SagaxPlanSharing.tla` and `proofs/lean/SagaxPlanEnvelope.lean`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sagax::{ArtifactOrigin, PlanArtifact, PlanEventKind};

use super::SagaxRuntime;
use crate::error::{QueryError, Result};

/// The format byte a shared plan message starts with.
pub const SHARED_PLAN_FORMAT: u8 = 1;

/// The largest shared plan message in bytes, format byte included.
pub const MAX_SHARED_PLAN_BYTES: usize = 16 * 1024;

/// The application topic the shared plans travel on.
pub const TOPIC: &str = "defradb/compiled-queries/1";

/// Takes a message to tell peers; `false` when it was not taken.
pub type ShareSink = Arc<dyn Fn(Vec<u8>) -> bool + Send + Sync>;

/// The shared plan message for `plan_bytes`, or `None` when it is empty or too large.
pub fn encode_shared_plan(plan_bytes: &[u8]) -> Option<Vec<u8>> {
    if plan_bytes.is_empty() || plan_bytes.len() >= MAX_SHARED_PLAN_BYTES {
        return None;
    }
    let mut message = Vec::with_capacity(plan_bytes.len() + 1);
    message.push(SHARED_PLAN_FORMAT);
    message.extend_from_slice(plan_bytes);
    Some(message)
}

/// The plan bytes in `message`, or `None` when it is empty, too large, of another format, or
/// carries no plan.
pub fn decode_shared_plan(message: &[u8]) -> Option<&[u8]> {
    match message.split_first() {
        Some((&SHARED_PLAN_FORMAT, plan))
            if !plan.is_empty() && message.len() <= MAX_SHARED_PLAN_BYTES =>
        {
            Some(plan)
        }
        _ => None,
    }
}

/// Whether a plan event is a shape to tell peers: compiled after this node ran it itself.
pub fn should_share(kind: PlanEventKind, exec_count: u64) -> bool {
    kind == PlanEventKind::Compiled && exec_count > 0
}

/// How many shared plans a node told, took, and dropped.
#[derive(Default)]
pub(crate) struct SharingCounters {
    pub(crate) shared: AtomicU64,
    pub(crate) received: AtomicU64,
    pub(crate) refused: AtomicU64,
    pub(crate) unsent: AtomicU64,
}

impl SagaxRuntime {
    /// Tell `sink` the shape of every plan this node compiles after running it itself,
    /// excluding plans that touch collections under an access policy (`reqs/defra/node.md`).
    pub fn set_share_sink(&self, sink: ShareSink) {
        let counters = Arc::clone(&self.sharing);
        let bindings = Arc::clone(&self.bindings);
        self.disseminator.set_hook(Arc::new(move |event| {
            if !should_share(event.kind, event.exec_count) {
                return;
            }
            let snap = bindings.load();
            let Ok(spec) = sagax::decode_plan(&event.artifact.plan_bytes) else {
                return;
            };
            if plan_touches_policied_collection(&spec.root, &snap) {
                return;
            }
            let taken = encode_shared_plan(&event.artifact.plan_bytes).is_some_and(|m| sink(m));
            if !taken {
                counters.unsent.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }

    /// Prepare and queue the compile of a plan a peer told, unless this node has it already.
    /// Runs no job: the compile is a background job of the runtime.
    pub fn accept_peer_plan(&self, plan_bytes: &[u8]) -> Result<bool> {
        let spec = sagax::decode_plan(plan_bytes)
            .map_err(|e| QueryError::execution(format!("shared plan refused: {e}")))?;
        let snap = self.bindings.load();
        if !peer_plan_respects_policies(&spec.root, None, &snap) {
            return Err(QueryError::execution(
                "shared plan refused: policied collection scan missing valid AccessGate",
            ));
        }
        let key = self.plan_key(plan_bytes);
        if self.engine.export_plan_by_key(&key, false).is_some() {
            return Ok(false);
        }
        let artifact = PlanArtifact::build(
            key,
            plan_bytes.to_vec(),
            None,
            None,
            self.config.integrity_key.as_ref(),
        );
        self.engine
            .import_plan_artifact(&artifact, ArtifactOrigin::RemotePeer, true)
            .map_err(|e| QueryError::execution(format!("shared plan refused: {e}")))?;
        Ok(true)
    }

    /// Count one shared plan published to the peers.
    pub fn count_shared(&self) {
        self.sharing.shared.fetch_add(1, Ordering::Relaxed);
    }

    /// Count one shared plan a peer told that this node prepared.
    pub fn count_received(&self) {
        self.sharing.received.fetch_add(1, Ordering::Relaxed);
    }

    /// Count one message a peer sent that this node dropped.
    pub fn count_refused(&self) {
        self.sharing.refused.fetch_add(1, Ordering::Relaxed);
    }

    /// Count one shape this node compiled that did not reach its peers.
    pub fn count_unsent(&self) {
        self.sharing.unsent.fetch_add(1, Ordering::Relaxed);
    }
}

fn collection_is_policied(collection: &schema::CollectionVersion) -> bool {
    collection.policy.is_some() || collection.policy_cid.is_some()
}

/// Returns `true` if any scan/lookup in `node` references a collection under an access policy.
/// Used to prevent outbound P2P dissemination of query shapes over policied collections
/// (`reqs/defra/node.md`), while still allowing local compilation via `AccessGate`.
pub(super) fn plan_touches_policied_collection(
    node: &sagax::PlanNode,
    bindings: &super::binding::Bindings,
) -> bool {
    use sagax::PlanNode;
    match node {
        PlanNode::Scan { collection, .. }
        | PlanNode::IndexScan { collection, .. }
        | PlanNode::KeyLookup { collection, .. } => bindings
            .by_id(*collection)
            .is_none_or(|b| collection_is_policied(&b.collection)),
        PlanNode::AccessGate { .. } => true,
        PlanNode::Filter { input, .. }
        | PlanNode::Project { input, .. }
        | PlanNode::Limit { input, .. }
        | PlanNode::Sort { input, .. }
        | PlanNode::TopK { input, .. }
        | PlanNode::Aggregate { input, .. }
        | PlanNode::Unnest { input, .. }
        | PlanNode::Distinct { input, .. }
        | PlanNode::HostStep { input, .. }
        | PlanNode::Sink { input, .. } => plan_touches_policied_collection(input, bindings),
        PlanNode::LookupJoin {
            left,
            right_collection,
            ..
        } => {
            bindings
                .by_id(*right_collection)
                .is_none_or(|b| collection_is_policied(&b.collection))
                || plan_touches_policied_collection(left, bindings)
        }
        PlanNode::HashJoin { left, right, .. }
        | PlanNode::SetOp { left, right, .. }
        | PlanNode::RankFusion { left, right, .. } => {
            plan_touches_policied_collection(left, bindings)
                || plan_touches_policied_collection(right, bindings)
        }
        PlanNode::NestJoin { parent, child, .. } => {
            plan_touches_policied_collection(parent, bindings)
                || plan_touches_policied_collection(child, bindings)
        }
        PlanNode::HostSource { .. } | PlanNode::KeptInput { .. } => false,
        // Fail closed for future `#[non_exhaustive]` `PlanNode` variants.
        _ => true,
    }
}

/// Returns `true` iff every scan/lookup in `node` exclusively targets `expected_collection`
/// (with no joins, unknown `#[non_exhaustive]` variants, or other collections).
pub(super) fn plan_targets_only_collection(
    node: &sagax::PlanNode,
    expected_collection: sagax::CollectionId,
) -> bool {
    use sagax::PlanNode;
    match node {
        PlanNode::Scan { collection, .. }
        | PlanNode::IndexScan { collection, .. }
        | PlanNode::KeyLookup { collection, .. } => *collection == expected_collection,
        PlanNode::Filter { input, .. }
        | PlanNode::Project { input, .. }
        | PlanNode::Limit { input, .. }
        | PlanNode::Sort { input, .. }
        | PlanNode::TopK { input, .. }
        | PlanNode::Aggregate { input, .. }
        | PlanNode::Unnest { input, .. }
        | PlanNode::Distinct { input, .. }
        | PlanNode::Sink { input, .. } => plan_targets_only_collection(input, expected_collection),
        _ => false,
    }
}

/// Extract the unique `AccessGate::id_col` from `node` if the plan contains at most one
/// `AccessGate` (`None` if zero or more than one `AccessGate` is present).
pub(super) fn single_access_gate_id_col(node: &sagax::PlanNode) -> Option<u16> {
    fn visit(node: &sagax::PlanNode, found: &mut Option<u16>, count: &mut usize) {
        use sagax::PlanNode;
        match node {
            PlanNode::AccessGate { input, id_col } => {
                *count += 1;
                *found = Some(*id_col);
                visit(input, found, count);
            }
            PlanNode::Filter { input, .. }
            | PlanNode::Project { input, .. }
            | PlanNode::Limit { input, .. }
            | PlanNode::Sort { input, .. }
            | PlanNode::TopK { input, .. }
            | PlanNode::Aggregate { input, .. }
            | PlanNode::Unnest { input, .. }
            | PlanNode::Distinct { input, .. }
            | PlanNode::HostStep { input, .. }
            | PlanNode::Sink { input, .. } => visit(input, found, count),
            PlanNode::LookupJoin { left, .. } => visit(left, found, count),
            PlanNode::HashJoin { left, right, .. }
            | PlanNode::SetOp { left, right, .. }
            | PlanNode::RankFusion { left, right, .. } => {
                visit(left, found, count);
                visit(right, found, count);
            }
            PlanNode::NestJoin { parent, child, .. } => {
                visit(parent, found, count);
                visit(child, found, count);
            }
            _ => {}
        }
    }
    let mut found = None;
    let mut count = 0;
    visit(node, &mut found, &mut count);
    if count == 1 {
        found
    } else {
        None
    }
}

/// Every scan over a policied collection in a peer-supplied or locally lowered plan must sit
/// directly beneath a [`sagax::PlanNode::AccessGate`] (with at most pure row-preserving
/// [`sagax::PlanNode::Filter`] stages in between), carrying `include_meta = true`
/// and gating on the scan's `_version` (`short_id`) metadata column (`projection.len() + 2`).
///
/// Additionally enforces:
/// - No nested `AccessGate` nodes (`AccessGate` over `AccessGate`).
/// - No blocking, projecting, limit, or join operator beneath an `AccessGate`.
/// - At most one `AccessGate` and at most one policied collection across the entire plan
///   (single-session execution cannot route independent `ReadAccessSession`s across joins
///   or set operations).
/// - Collections with an unresolved `policy_cid` (`policy.is_none() && policy_cid.is_some()`)
///   are refused unconditionally, even behind an `AccessGate`.
pub(super) fn peer_plan_respects_policies(
    node: &sagax::PlanNode,
    gate_id_col: Option<u16>,
    bindings: &super::binding::Bindings,
) -> bool {
    let mut gate_count = usize::from(gate_id_col.is_some());
    let mut policied_collection: Option<sagax::CollectionId> = None;
    check_plan_policies(
        node,
        gate_id_col,
        bindings,
        &mut gate_count,
        &mut policied_collection,
    )
}

fn check_plan_policies(
    node: &sagax::PlanNode,
    gate_id_col: Option<u16>,
    bindings: &super::binding::Bindings,
    gate_count: &mut usize,
    policied_collection: &mut Option<sagax::CollectionId>,
) -> bool {
    use sagax::PlanNode;
    match node {
        PlanNode::Scan {
            collection,
            projection,
            include_meta,
            ..
        } => {
            let Some(binding) = bindings.by_id(*collection) else {
                return false;
            };
            if binding.collection.policy.is_none() {
                // Unresolved `policy_cid` is ineligible; unpolicied scans must not carry a stray gate.
                return binding.collection.policy_cid.is_none() && gate_id_col.is_none();
            }
            if let Some(prev) = *policied_collection {
                if prev != *collection {
                    return false;
                }
            } else {
                *policied_collection = Some(*collection);
            }
            let expected_id_col = u16::try_from(projection.len().saturating_add(2)).ok();
            *include_meta && gate_id_col.is_some() && gate_id_col == expected_id_col
        }
        PlanNode::IndexScan { collection, .. } | PlanNode::KeyLookup { collection, .. } => {
            gate_id_col.is_none()
                && bindings
                    .by_id(*collection)
                    .is_some_and(|b| !collection_is_policied(&b.collection))
        }
        PlanNode::AccessGate { input, id_col } => {
            // Reject nested AccessGate and reject plans with more than one AccessGate.
            if gate_id_col.is_some() || *gate_count >= 1 {
                return false;
            }
            *gate_count += 1;
            check_plan_policies(
                input,
                Some(*id_col),
                bindings,
                gate_count,
                policied_collection,
            )
        }
        // Only row-preserving `Filter` stages preserve column indices and may sit
        // between a policied `Scan` and its `AccessGate`.
        PlanNode::Filter { input, .. } => check_plan_policies(
            input,
            gate_id_col,
            bindings,
            gate_count,
            policied_collection,
        ),
        // Any blocking, projecting, or cardinality-changing operator may never sit
        // beneath an `AccessGate` (`AccessGate` above `Limit`/`Aggregate`/`Project`
        // would leak or distort cardinality before policy filtering).
        PlanNode::Project { input, .. }
        | PlanNode::Limit { input, .. }
        | PlanNode::Sort { input, .. }
        | PlanNode::TopK { input, .. }
        | PlanNode::Aggregate { input, .. }
        | PlanNode::Unnest { input, .. }
        | PlanNode::Distinct { input, .. }
        | PlanNode::HostStep { input, .. }
        | PlanNode::Sink { input, .. } => {
            gate_id_col.is_none()
                && check_plan_policies(input, None, bindings, gate_count, policied_collection)
        }
        PlanNode::LookupJoin {
            left,
            right_collection,
            ..
        } => {
            if gate_id_col.is_some() {
                return false;
            }
            let right_ok = bindings
                .by_id(*right_collection)
                .is_some_and(|b| !collection_is_policied(&b.collection));
            right_ok && check_plan_policies(left, None, bindings, gate_count, policied_collection)
        }
        PlanNode::HashJoin { left, right, .. }
        | PlanNode::SetOp { left, right, .. }
        | PlanNode::RankFusion { left, right, .. } => {
            gate_id_col.is_none()
                && check_plan_policies(left, None, bindings, gate_count, policied_collection)
                && check_plan_policies(right, None, bindings, gate_count, policied_collection)
        }
        PlanNode::NestJoin { parent, child, .. } => {
            gate_id_col.is_none()
                && check_plan_policies(parent, None, bindings, gate_count, policied_collection)
                && check_plan_policies(child, None, bindings, gate_count, policied_collection)
        }
        PlanNode::HostSource { .. } | PlanNode::KeptInput { .. } => gate_id_col.is_none(),
        // Fail closed for future `#[non_exhaustive]` `PlanNode` variants.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use schema::{CollectionVersion, FieldDescription, FieldKind, PolicyDescription};

    use crate::sagax_bridge::{SagaxConfig, SagaxRuntime};

    fn policied_collection() -> Arc<CollectionVersion> {
        let mut col = CollectionVersion::new(
            "User",
            "v1",
            "col1",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), schema::CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), schema::CType::LwwRegister),
            ],
        );
        col.policy = Some(PolicyDescription::new("pol1", "users"));
        Arc::new(col)
    }

    #[test]
    fn accept_peer_plan_rejects_access_gate_bypass_shapes() {
        let rt = SagaxRuntime::new(SagaxConfig::default()).unwrap();
        let col = policied_collection();
        let binding = rt.binding(&col).unwrap();
        let (age_fid, _) = binding.field("age").unwrap();

        let encode = |spec: &sagax::PlanSpec| {
            let mut out = Vec::new();
            sagax::encode_plan(spec, &mut out).unwrap();
            out
        };

        // 1. Valid: AccessGate directly over Scan(include_meta=true, id_col = proj.len() + 2 = 3).
        let valid = encode(&sagax::PlanSpec {
            param_types: vec![],
            root: sagax::PlanNode::AccessGate {
                input: Box::new(sagax::PlanNode::Scan {
                    collection: binding.id,
                    projection: vec![age_fid],
                    reverse: false,
                    include_meta: true,
                }),
                id_col: 3,
            },
        });
        assert!(rt.accept_peer_plan(&valid).is_ok());

        // 2. Bypass: Scan without AccessGate must be refused.
        let ungated = encode(&sagax::PlanSpec {
            param_types: vec![],
            root: sagax::PlanNode::Scan {
                collection: binding.id,
                projection: vec![age_fid],
                reverse: false,
                include_meta: true,
            },
        });
        assert!(rt.accept_peer_plan(&ungated).is_err());

        // 3. Bypass: AccessGate with spoofed `id_col = 0` (user field instead of `_version`).
        let spoofed = encode(&sagax::PlanSpec {
            param_types: vec![],
            root: sagax::PlanNode::AccessGate {
                input: Box::new(sagax::PlanNode::Scan {
                    collection: binding.id,
                    projection: vec![age_fid],
                    reverse: false,
                    include_meta: true,
                }),
                id_col: 0,
            },
        });
        assert!(rt.accept_peer_plan(&spoofed).is_err());

        // 4. Bypass: AccessGate placed ABOVE Limit.
        let above_limit = encode(&sagax::PlanSpec {
            param_types: vec![sagax::DataType::Int64, sagax::DataType::Int64],
            root: sagax::PlanNode::AccessGate {
                input: Box::new(sagax::PlanNode::Limit {
                    input: Box::new(sagax::PlanNode::Scan {
                        collection: binding.id,
                        projection: vec![age_fid],
                        reverse: false,
                        include_meta: true,
                    }),
                    limit_param: 0,
                    offset_param: 1,
                }),
                id_col: 3,
            },
        });
        assert!(rt.accept_peer_plan(&above_limit).is_err());

        // 5. Bypass: AccessGate placed ABOVE Aggregate.
        let above_agg = encode(&sagax::PlanSpec {
            param_types: vec![],
            root: sagax::PlanNode::AccessGate {
                input: Box::new(sagax::PlanNode::Aggregate {
                    input: Box::new(sagax::PlanNode::Scan {
                        collection: binding.id,
                        projection: vec![age_fid],
                        reverse: false,
                        include_meta: true,
                    }),
                    group_by: vec![],
                    aggs: vec![sagax::AggSpec {
                        kind: sagax::AggregateKind::Count,
                        expr: None,
                        filter: None,
                    }],
                    keep_group_members: false,
                }),
                id_col: 0,
            },
        });
        assert!(rt.accept_peer_plan(&above_agg).is_err());

        // 6. `import_plan_artifact` must enforce the same policy gate as `accept_peer_plan`.
        let bad_artifact =
            sagax::PlanArtifact::build(rt.plan_key(&ungated), ungated, None, None, None);
        assert!(rt
            .import_plan_artifact(&col, &bad_artifact.encode())
            .is_err());

        // 7. `export_plan_artifact` must refuse to export policied plans for PINC broadcast.
        assert_eq!(rt.export_plan_artifact(&col, &valid, false).unwrap(), None);
    }

    #[test]
    fn peer_plan_respects_policies_rejects_unresolved_policy_cid_and_policied_lookup_join() {
        let rt = SagaxRuntime::new(SagaxConfig::default()).unwrap();
        let mut unresolved = CollectionVersion::new(
            "PendingPolicy",
            "v-unresolved",
            "col-unresolved",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), schema::CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), schema::CType::LwwRegister),
            ],
        );
        unresolved.policy = None;
        unresolved.policy_cid = Some("bafy-unresolved-policy".to_owned());
        let unresolved = Arc::new(unresolved);
        let unresolved_binding = rt.binding(&unresolved).unwrap();
        let (u_age_fid, _) = unresolved_binding.field("age").unwrap();

        let plain = Arc::new(CollectionVersion::new(
            "Public",
            "v-public",
            "col-public",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), schema::CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), schema::CType::LwwRegister),
            ],
        ));
        let plain_binding = rt.binding(&plain).unwrap();
        let (p_age_fid, _) = plain_binding.field("age").unwrap();

        let policied = policied_collection();
        let policied_binding = rt.binding(&policied).unwrap();
        let (pol_age_fid, _) = policied_binding.field("age").unwrap();

        let encode = |spec: &sagax::PlanSpec| {
            let mut out = Vec::new();
            sagax::encode_plan(spec, &mut out).unwrap();
            out
        };

        // 1. Unresolved `policy_cid` without AccessGate must be refused.
        let unresolved_ungated = encode(&sagax::PlanSpec {
            param_types: vec![],
            root: sagax::PlanNode::Scan {
                collection: unresolved_binding.id,
                projection: vec![u_age_fid],
                reverse: false,
                include_meta: true,
            },
        });
        assert!(rt.accept_peer_plan(&unresolved_ungated).is_err());

        // 2. Unresolved `policy_cid` even WITH AccessGate must be refused (ineligible).
        let unresolved_gated = encode(&sagax::PlanSpec {
            param_types: vec![],
            root: sagax::PlanNode::AccessGate {
                input: Box::new(sagax::PlanNode::Scan {
                    collection: unresolved_binding.id,
                    projection: vec![u_age_fid],
                    reverse: false,
                    include_meta: true,
                }),
                id_col: 3,
            },
        });
        assert!(rt.accept_peer_plan(&unresolved_gated).is_err());

        // 3. `export_plan_artifact` refuses unresolved `policy_cid` plans.
        assert_eq!(
            rt.export_plan_artifact(&unresolved, &unresolved_gated, false)
                .unwrap(),
            None
        );

        // 4. `LookupJoin` whose right side is inline-policied or has unresolved `policy_cid`
        //    must be refused (inner lookup rows are not gated by an outer AccessGate).
        for (right_id, right_fid) in [
            (policied_binding.id, pol_age_fid),
            (unresolved_binding.id, u_age_fid),
        ] {
            let lookup_join = encode(&sagax::PlanSpec {
                param_types: vec![],
                root: sagax::PlanNode::LookupJoin {
                    left: Box::new(sagax::PlanNode::Scan {
                        collection: plain_binding.id,
                        projection: vec![p_age_fid],
                        reverse: false,
                        include_meta: false,
                    }),
                    right_collection: right_id,
                    left_key_col: 0,
                    right_projection: vec![right_fid],
                    kind: sagax::JoinKind::Inner,
                },
            });
            assert!(rt.accept_peer_plan(&lookup_join).is_err());
        }
    }

    #[test]
    fn peer_plan_respects_policies_rejects_nested_gates_and_multi_gate_joins() {
        let rt = SagaxRuntime::new(SagaxConfig::default()).unwrap();
        let col_a = policied_collection();
        let mut col_b = CollectionVersion::new(
            "Order",
            "v2",
            "col2",
            vec![
                FieldDescription::new("1", "_docID", FieldKind::doc_id(), schema::CType::None),
                FieldDescription::new("2", "age", FieldKind::int(), schema::CType::LwwRegister),
            ],
        );
        col_b.policy = Some(PolicyDescription::new("pol2", "orders"));
        let col_b = Arc::new(col_b);

        let bind_a = rt.binding(&col_a).unwrap();
        let bind_b = rt.binding(&col_b).unwrap();
        let (age_a, _) = bind_a.field("age").unwrap();
        let (age_b, _) = bind_b.field("age").unwrap();

        let gated_scan = |col_id, fid| sagax::PlanNode::AccessGate {
            input: Box::new(sagax::PlanNode::Scan {
                collection: col_id,
                projection: vec![fid],
                reverse: false,
                include_meta: true,
            }),
            id_col: 3,
        };
        let encode = |root: sagax::PlanNode| {
            let mut out = Vec::new();
            sagax::encode_plan(
                &sagax::PlanSpec {
                    param_types: vec![],
                    root,
                },
                &mut out,
            )
            .unwrap();
            out
        };

        // 1. Nested AccessGate over AccessGate (even with matching or spoofed id_col) must be refused.
        let nested = encode(sagax::PlanNode::AccessGate {
            input: Box::new(gated_scan(bind_a.id, age_a)),
            id_col: 0,
        });
        assert!(rt.accept_peer_plan(&nested).is_err());
        let nested_same_col = encode(sagax::PlanNode::AccessGate {
            input: Box::new(gated_scan(bind_a.id, age_a)),
            id_col: 3,
        });
        assert!(rt.accept_peer_plan(&nested_same_col).is_err());

        // 2. HashJoin with two policied branches (>1 AccessGate / >1 policied collection) refused.
        let hash_join = encode(sagax::PlanNode::HashJoin {
            left: Box::new(gated_scan(bind_a.id, age_a)),
            right: Box::new(gated_scan(bind_b.id, age_b)),
            left_keys: vec![sagax::Expr::Column(0)],
            right_keys: vec![sagax::Expr::Column(0)],
            on_filter: None,
            kind: sagax::JoinKind::Inner,
        });
        assert!(rt.accept_peer_plan(&hash_join).is_err());

        // 3. SetOp with two gated policied branches refused.
        let set_op = encode(sagax::PlanNode::SetOp {
            left: Box::new(gated_scan(bind_a.id, age_a)),
            right: Box::new(gated_scan(bind_a.id, age_a)),
            kind: sagax::SetOpKind::Union,
        });
        assert!(rt.accept_peer_plan(&set_op).is_err());

        // 4. RankFusion with two gated policied branches refused.
        let rank_fusion = encode(sagax::PlanNode::RankFusion {
            left: Box::new(gated_scan(bind_a.id, age_a)),
            right: Box::new(gated_scan(bind_b.id, age_b)),
            id_col: 0,
            score_col: 0,
            k_param: 0,
        });
        assert!(rt.accept_peer_plan(&rank_fusion).is_err());

        // 5. NestJoin with two gated policied branches refused.
        let nest_join = encode(sagax::PlanNode::NestJoin {
            parent: Box::new(gated_scan(bind_a.id, age_a)),
            child: Box::new(gated_scan(bind_b.id, age_b)),
            parent_key: sagax::Expr::Column(0),
            child_key: sagax::Expr::Column(0),
            child_sort: vec![],
            child_limit_param: None,
            child_offset_param: None,
        });
        assert!(rt.accept_peer_plan(&nest_join).is_err());
    }
}
