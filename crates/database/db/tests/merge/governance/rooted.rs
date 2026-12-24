//! A collection that declares a governance root is judged by a node's merge
//! validator with no claim by name, so a node that has a validator judges one
//! defined after it started. A node with no merge validator, or with no merge
//! governance at all, handles such a collection as it handles any other.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

const LEDGER_SDL: &str = r#"type Ledger @governed(root: "root-a") { entry: String }"#;
const PLAIN_SDL: &str = "type Plain { entry: String }";
const POLICIED_LEDGER_SDL: &str = r#"type Ledger @governed(root: "root-a") @policy(id: "policy-1", resource: "ledger") { entry: String }"#;

const NO_VALIDATOR: &str = "collection Ledger is governed but no merge validator is installed";

/// Gives one verdict for every composite it is asked about, and counts the
/// asking.
struct Counting {
    verdict: MergeVerdict,
    asked: AtomicUsize,
}

impl Counting {
    fn giving(verdict: MergeVerdict) -> Arc<Self> {
        Arc::new(Self {
            verdict,
            asked: AtomicUsize::new(0),
        })
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MergeValidator for Counting {
    async fn validate(
        &self,
        _candidate: &MergeCandidate<'_>,
        _view: &dyn MergeView,
    ) -> db::Result<MergeVerdict> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(self.verdict.clone())
    }
}

/// Governance that claims no collection by name.
fn claiming_nothing() -> MergeGovernance {
    MergeGovernance::new(Vec::<String>::new())
}

/// A running node that claimed nothing, judging with `validator`.
async fn node_judging_with(validator: &Arc<Counting>) -> Node {
    Node::open(
        RegolithStore::in_memory().unwrap(),
        claiming_nothing().with_validator(validator.clone()),
        true,
    )
    .await
}

/// A running node on which no merge governance was ever installed.
async fn node_without_governance(store: RegolithStore) -> Node {
    let store = Arc::new(store);
    let db = Arc::new(
        DB::open_from_arc_with_options(store.clone(), DbOptions::default())
            .await
            .unwrap(),
    );
    Node::assemble(db, store)
}

/// Define a collection on a node that is already running.
async fn define(node: &Node, sdl: &str) {
    node.db
        .add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .unwrap();
}

/// Offer `authored` to the node as a peer would, keeping an error as an
/// error.
async fn offer(authored: &Genesis, node: &Node, creator: &str) -> Result<MergeOutcome, String> {
    authored.store(node).await;
    node.handler
        .handle_block(
            &authored.cid,
            authored.bytes(),
            BlockMetadata::normal(
                &authored.doc_id,
                &authored.collection_id,
                creator,
                Some("peer"),
                false,
            ),
        )
        .await
        .map_err(|error| error.to_string())
}

#[test]
fn a_rooted_collection_defined_after_start_is_judged_with_no_claim() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::reject("no"));
        let node = node_judging_with(&validator).await;
        let writer = signer();

        define(&node, LEDGER_SDL).await;
        let entry = genesis(&target(LEDGER_SDL), "entry", "x", &writer);

        assert_eq!(
            entry.merge(&node, &writer.did).await,
            MergeOutcome::rejected("no")
        );
        assert_eq!(validator.asked(), 1);
        assert!(node.doc_ids("Ledger").await.is_empty());
    })
    .unwrap()
}

#[test]
fn a_rooted_collection_merges_what_the_validator_accepts() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::Accept);
        let node = node_judging_with(&validator).await;
        let writer = signer();

        define(&node, LEDGER_SDL).await;
        let entry = genesis(&target(LEDGER_SDL), "entry", "x", &writer);

        assert_eq!(entry.merge(&node, &writer.did).await, MergeOutcome::Merged);
        assert_eq!(validator.asked(), 1);
        assert_eq!(node.doc_ids("Ledger").await, vec![entry.doc_id.clone()]);
    })
    .unwrap()
}

#[test]
fn a_collection_with_no_root_and_no_claim_merges_unjudged() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::reject("no"));
        let node = node_judging_with(&validator).await;
        let writer = signer();

        define(&node, PLAIN_SDL).await;
        let entry = genesis(&target(PLAIN_SDL), "entry", "x", &writer);

        assert_eq!(entry.merge(&node, &writer.did).await, MergeOutcome::Merged);
        assert_eq!(validator.asked(), 0);
        assert_eq!(node.doc_ids("Plain").await, vec![entry.doc_id.clone()]);
    })
    .unwrap()
}

/// Governance with no merge validator, as an application that installs only
/// a read or write validator has: the root alone governs nothing there.
#[test]
fn a_rooted_collection_on_a_node_with_no_validator_merges_as_before() {
    workers::block_on(async {
        let node = Node::open(
            RegolithStore::in_memory().unwrap(),
            claiming_nothing(),
            true,
        )
        .await;
        let writer = signer();

        define(&node, LEDGER_SDL).await;
        let entry = genesis(&target(LEDGER_SDL), "entry", "x", &writer);

        assert_eq!(entry.merge(&node, &writer.did).await, MergeOutcome::Merged);
        assert_eq!(node.handler.deferred_composites(), 0);
        assert_eq!(node.doc_ids("Ledger").await, vec![entry.doc_id.clone()]);
    })
    .unwrap()
}

#[test]
fn a_rooted_collection_on_a_node_without_governance_merges_as_before() {
    workers::block_on(async {
        let node = node_without_governance(RegolithStore::in_memory().unwrap()).await;
        let writer = signer();
        define(&node, LEDGER_SDL).await;
        define(&node, PLAIN_SDL).await;

        let entry = genesis(&target(LEDGER_SDL), "entry", "from a peer", &writer);
        assert_eq!(entry.merge(&node, &writer.did).await, MergeOutcome::Merged);
        assert_eq!(node.handler.deferred_composites(), 0);

        node.create_locally("Ledger", r#"{"entry": "written here"}"#)
            .await;
        assert_eq!(node.doc_ids("Ledger").await.len(), 2);

        let plain = genesis(&target(PLAIN_SDL), "entry", "from a peer", &writer);
        assert_eq!(plain.merge(&node, &writer.did).await, MergeOutcome::Merged);
    })
    .unwrap()
}

/// A name claim with no validator holds every composite unmerged, whether or
/// not the collection declares a root.
#[test]
fn a_claimed_rooted_collection_with_no_validator_is_held_as_before() {
    workers::block_on(async {
        let node = Node::open(
            RegolithStore::in_memory().unwrap(),
            MergeGovernance::new(["Ledger"]),
            true,
        )
        .await;
        let writer = signer();

        define(&node, LEDGER_SDL).await;
        let entry = genesis(&target(LEDGER_SDL), "entry", "x", &writer);

        assert_eq!(
            entry.merge(&node, &writer.did).await,
            MergeOutcome::retryable_skip(NO_VALIDATOR)
        );
        assert_eq!(node.handler.deferred_composites(), 0);
        assert!(node.doc_ids("Ledger").await.is_empty());
        assert_eq!(node.handler.sweep_unmerged_governed().await, 0);
    })
    .unwrap()
}

/// ACP takes precedence over a declared root: a rooted collection that also
/// carries `@policy` is not judged on a node that did not claim its name, so
/// it takes the ACP merge path.
#[test]
#[mantra_macros::req_test("defra.net.governed.policy_left_to_acp")]
fn a_rooted_collection_with_a_policy_is_not_judged_unless_claimed() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::reject("no"));
        let node = node_judging_with(&validator).await;
        let writer = signer();

        define(&node, POLICIED_LEDGER_SDL).await;
        let entry = genesis(&target(POLICIED_LEDGER_SDL), "entry", "x", &writer);

        assert_eq!(entry.merge(&node, &writer.did).await, MergeOutcome::Merged);
        assert_eq!(validator.asked(), 0);
        assert_eq!(node.doc_ids("Ledger").await, vec![entry.doc_id.clone()]);
    })
    .unwrap()
}

/// A definition can be rebuilt with the policy CID its version ID binds before
/// the policy itself is held. No ACP gate treats that version as protected,
/// since they read the held policy, so its declared root keeps it judged.
#[test]
#[mantra_macros::req_test("defra.net.governed.policy_cid_judged")]
fn a_rooted_collection_with_only_a_policy_cid_is_judged() {
    let validator = Counting::giving(MergeVerdict::reject("no"));
    let governance = claiming_nothing().with_validator(validator);
    let mut collection = crate::common::schema::parsed(LEDGER_SDL);
    collection.policy_cid = Some("policy-cid".to_string());

    assert!(governance.governs(&collection));
}

/// A local patch can put only the policy CID on a rooted collection. Access
/// control does not act on that field, so the collection stays judged.
#[test]
#[mantra_macros::req_test("defra.net.governed.policy_cid_judged")]
fn a_local_policy_cid_patch_keeps_a_rooted_collection_judged() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::reject("no"));
        let node = node_judging_with(&validator).await;
        let writer = signer();
        define(&node, LEDGER_SDL).await;

        node.db
            .patch_collection(
                &defra_core::RequestContext::default(),
                r#"[{"op":"add","path":"/Ledger/PolicyCID","value":"cid-x"}]"#,
                None,
            )
            .await
            .unwrap();

        let patched = node.db.get_collection("Ledger").unwrap().unwrap();
        assert!(patched.schema().policy_cid.is_some());
        assert!(patched.schema().policy.is_none());

        let entry = genesis(&node.target("Ledger"), "entry", "x", &writer);
        assert_eq!(
            entry.merge(&node, &writer.did).await,
            MergeOutcome::rejected("no")
        );
        assert_eq!(validator.asked(), 1);
        assert!(node.doc_ids("Ledger").await.is_empty());
    })
    .unwrap()
}

/// A peer's definition patch can rebuild a rooted collection with only the
/// policy CID. The version is not policied for access control, so its
/// composites stay judged rather than merging unjudged.
#[test]
#[mantra_macros::req_test("defra.net.governed.policy_cid_judged")]
fn a_peer_policy_cid_patch_keeps_a_rooted_collection_judged() {
    use defra_core::block::CollectionDefinitionDeltaPayload;
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::reject("no"));
        let node = node_judging_with(&validator).await;
        let writer = signer();
        define(&node, LEDGER_SDL).await;
        let rooted = node.target("Ledger");
        let head: Cid = rooted.version_id.parse().unwrap();

        let payload = CollectionDefinitionDeltaPayload::new(1).with_policy_cid(head);
        let block = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(payload)),
            vec![head],
            vec![],
        );
        let cid = block.generate_cid().unwrap();
        let bytes = block.to_dag_cbor().unwrap();
        node.blockstore.put(&cid, &bytes).await.unwrap();
        assert_eq!(
            node.handler
                .handle_block(
                    &cid,
                    &bytes,
                    BlockMetadata::normal("", "", "peer-did", Some("peer"), false),
                )
                .await
                .unwrap(),
            MergeOutcome::Merged
        );

        let patched = node.db.get_collection("Ledger").unwrap().unwrap();
        assert!(patched.schema().policy_cid.is_some());
        assert!(patched.schema().policy.is_none());

        let entry = genesis(&rooted, "entry", "x", &writer);
        assert_eq!(
            entry.merge(&node, &writer.did).await,
            MergeOutcome::rejected("no")
        );
        assert_eq!(validator.asked(), 1);
        assert!(node.doc_ids("Ledger").await.is_empty());
    })
    .unwrap()
}

/// A policy is part of a collection version, not its collection ID. Two nodes
/// can hold different versions under one ID and route the same composite
/// differently. This pins the known limit documented on `MergeGovernance`:
/// convergence is promised only when validating nodes agree on `@policy`.
#[test]
fn validating_nodes_with_different_policy_definitions_can_split() {
    workers::block_on(async {
        let plain_validator = Counting::giving(MergeVerdict::reject("no"));
        let policied_validator = Counting::giving(MergeVerdict::reject("no"));
        let plain = node_judging_with(&plain_validator).await;
        let policied = node_judging_with(&policied_validator).await;
        define(&plain, LEDGER_SDL).await;
        define(&policied, POLICIED_LEDGER_SDL).await;
        assert_eq!(
            plain.target("Ledger").collection_id,
            policied.target("Ledger").collection_id
        );

        let writer = signer();
        let entry = genesis(&target(LEDGER_SDL), "entry", "x", &writer);

        assert_eq!(
            entry.merge(&plain, &writer.did).await,
            MergeOutcome::rejected("no")
        );
        assert_eq!(
            entry.merge(&policied, &writer.did).await,
            MergeOutcome::Merged
        );
        assert_eq!(plain_validator.asked(), 1);
        assert_eq!(policied_validator.asked(), 0);
        assert!(plain.doc_ids("Ledger").await.is_empty());
        assert_eq!(policied.doc_ids("Ledger").await, vec![entry.doc_id.clone()]);
    })
    .unwrap();
}

/// A name claim still governs a collection that carries `@policy`.
#[test]
#[mantra_macros::req_test("defra.net.governed.policy_left_to_acp")]
fn a_claimed_collection_with_a_policy_is_judged_as_before() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::reject("no"));
        let node = Node::open(
            RegolithStore::in_memory().unwrap(),
            MergeGovernance::new(["Ledger"]).with_validator(validator.clone()),
            true,
        )
        .await;
        let writer = signer();

        define(&node, POLICIED_LEDGER_SDL).await;
        let entry = genesis(&target(POLICIED_LEDGER_SDL), "entry", "x", &writer);

        assert_eq!(
            entry.merge(&node, &writer.did).await,
            MergeOutcome::rejected("no")
        );
        assert_eq!(validator.asked(), 1);
        assert!(node.doc_ids("Ledger").await.is_empty());
    })
    .unwrap()
}

/// A rooted collection is resolved from the block alone on a node that judges
/// it: were the carrier's collection id honoured, a sender could file a
/// composite of a version this node does not hold under the governed
/// collection.
#[test]
fn a_rooted_collection_is_not_resolved_from_the_carrier() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::Accept);
        let node = node_judging_with(&validator).await;
        let writer = signer();
        define(&node, LEDGER_SDL).await;

        let stray = genesis(
            &Target {
                version_id: "unknown-version".to_string(),
                collection_id: target(LEDGER_SDL).collection_id,
            },
            "entry",
            "x",
            &writer,
        );

        assert_eq!(
            stray.merge(&node, &writer.did).await,
            MergeOutcome::retryable_skip(
                "schema version unknown-version is not held; a governed collection is resolved only from the block"
            )
        );
        assert_eq!(validator.asked(), 0);
        assert!(node.doc_ids("Ledger").await.is_empty());
    })
    .unwrap()
}

#[test]
fn an_update_ahead_of_its_genesis_in_a_rooted_collection_waits_for_it() {
    workers::block_on(async {
        let validator = Counting::giving(MergeVerdict::Accept);
        let node = node_judging_with(&validator).await;
        let writer = signer();
        define(&node, LEDGER_SDL).await;

        let ledger = target(LEDGER_SDL);
        let created = genesis(&ledger, "entry", "first", &writer);
        let updated = authored(&ledger, Some(&created), "entry", "second", &writer);

        assert_eq!(
            updated.merge(&node, &writer.did).await,
            MergeOutcome::retryable_skip("document genesis not held")
        );
        assert_eq!(node.handler.deferred_composites(), 1);

        assert_eq!(
            created.merge(&node, &writer.did).await,
            MergeOutcome::Merged
        );
        assert_eq!(
            field_value(&node, "Ledger", &created.doc_id, "entry").await,
            Some("second".to_string())
        );
        assert_eq!(node.handler.deferred_composites(), 0);
    })
    .unwrap()
}

/// Without a validator an update ahead of its genesis fares in a rooted
/// collection as in one with no root: it fails, and nothing is deferred for
/// it.
#[test]
fn an_unresolved_update_in_a_rooted_collection_without_a_validator_fares_as_before() {
    workers::block_on(async {
        let node = node_without_governance(RegolithStore::in_memory().unwrap()).await;
        let writer = signer();
        define(&node, LEDGER_SDL).await;
        define(&node, PLAIN_SDL).await;

        let unresolved = |sdl: &str| {
            let target = target(sdl);
            let created = genesis(&target, "entry", "first", &writer);
            authored(&target, Some(&created), "entry", "second", &writer)
        };
        let rooted = offer(&unresolved(LEDGER_SDL), &node, &writer.did).await;
        let plain = offer(&unresolved(PLAIN_SDL), &node, &writer.did).await;

        assert!(plain.is_err(), "{plain:?}");
        assert!(rooted.is_err(), "{rooted:?}");
        assert_eq!(node.handler.deferred_composites(), 0);
        assert!(node.forwarded().is_empty());
        assert!(node.doc_ids("Ledger").await.is_empty());
    })
    .unwrap()
}

/// A composite a node held under a name claim, before it had a validator, is
/// judged once the node runs with one that claims nothing: the root governs
/// it there, and the sweep finds it unmerged after the restart.
#[test]
fn a_held_rooted_composite_is_judged_once_the_node_has_a_validator() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node");
        let writer = signer();
        let entry = genesis(&target(LEDGER_SDL), "entry", "x", &writer);

        {
            let node = Node::open(
                RegolithStore::open(&path).unwrap(),
                MergeGovernance::new(["Ledger"]),
                true,
            )
            .await;
            define(&node, LEDGER_SDL).await;
            assert_eq!(
                entry.merge(&node, &writer.did).await,
                MergeOutcome::retryable_skip(NO_VALIDATOR)
            );
            node.db.close().await.unwrap();
        }

        let validator = Counting::giving(MergeVerdict::Accept);
        let node = Node::open(
            RegolithStore::open(&path).unwrap(),
            claiming_nothing().with_validator(validator.clone()),
            false,
        )
        .await;
        assert!(node.doc_ids("Ledger").await.is_empty());

        assert_eq!(node.handler.sweep_unmerged_governed().await, 1);

        assert_eq!(validator.asked(), 1);
        assert_eq!(node.doc_ids("Ledger").await, vec![entry.doc_id.clone()]);
        assert_eq!(node.forwarded(), vec![entry.cid]);
    })
    .unwrap()
}
