use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use acp_light_client::{HeaderStream, TransportError};
use futures::future::BoxFuture;
use futures::FutureExt as _;
use regolith::sync::{Atom, SegQueue};
use serde_json::Value;
use vera_domain::Block;

use super::*;
use crate::vera_rs::test_home::TestHome;

/// A home serving one of its histories by height, with the ancestry proofs
/// that history gives, and nothing below its pruned floor.
struct Home {
    deployment: TestHome,
    histories: Vec<Vec<Block>>,
    serving: AtomicUsize,
    proof_history: AtomicUsize,
    floor: AtomicU64,
    max_span: u64,
    asked: SegQueue<(u64, u64)>,
    /// A held height that moves while a proof is in flight: what a light
    /// client does when another read verifies a newer revision meanwhile.
    advance: Atom<Option<(Arc<AtomicU64>, u64)>>,
}

impl Home {
    fn new(deployment: TestHome, histories: Vec<Vec<Block>>) -> Arc<Self> {
        Arc::new(Self {
            deployment,
            histories,
            serving: AtomicUsize::new(0),
            proof_history: AtomicUsize::new(usize::MAX),
            floor: AtomicU64::new(0),
            max_span: u64::MAX,
            asked: SegQueue::new(),
            advance: Atom::new(None),
        })
    }

    fn with_span(deployment: TestHome, histories: Vec<Vec<Block>>, max_span: u64) -> Arc<Self> {
        Arc::new(Self {
            deployment,
            histories,
            serving: AtomicUsize::new(0),
            proof_history: AtomicUsize::new(usize::MAX),
            floor: AtomicU64::new(0),
            max_span,
            asked: SegQueue::new(),
            advance: Atom::new(None),
        })
    }

    fn history(&self) -> &[Block] {
        &self.histories[self.serving.load(Ordering::SeqCst)]
    }

    fn proof(&self, from: u64, to: u64) -> Result<Value, TransportError> {
        self.asked.push((from, to));
        self.advance.peek(|advance| {
            if let Some((held, height)) = advance {
                held.store(*height, Ordering::SeqCst);
            }
        });
        if from < self.floor.load(Ordering::SeqCst) {
            return Err(TransportError::Rpc {
                method: "vera_getAncestryProof",
                code: -32000,
                message: "history pruned".into(),
            });
        }
        if to.saturating_sub(from) > self.max_span {
            return Err(TransportError::Rpc {
                method: "vera_getAncestryProof",
                code: -32000,
                message: "ancestry span too large".into(),
            });
        }
        let history = self
            .histories
            .get(self.proof_history.load(Ordering::SeqCst))
            .map_or_else(|| self.history(), Vec::as_slice);
        let ids: Vec<_> = history[from as usize..to as usize]
            .iter()
            .map(Block::id)
            .collect();
        let proof = history[from as usize]
            .ancestry
            .prove(from, &ids, from)
            .map_err(TransportError::other)?;
        serde_json::to_value(proof).map_err(TransportError::other)
    }

    fn newest(&self) -> &Block {
        self.history().last().expect("a history holds a block")
    }

    /// The certified change of the history it serves: the first block of a
    /// later term than its parent's renews the term at that parent.
    fn change(&self) -> Option<(&Block, u64)> {
        self.history()
            .windows(2)
            .find(|pair| pair[1].term > pair[0].term)
            .map(|pair| (&pair[0], pair[1].term))
    }

    fn term_history(&self, before: Option<u64>) -> Result<Value, TransportError> {
        match self.change() {
            Some((cut, term)) if before.is_some_and(|before| term < before) => {
                serde_json::to_value(self.deployment.history_entry(cut, term))
                    .map_err(TransportError::other)
            }
            _ => Ok(Value::Null),
        }
    }

    fn term_certificate(&self) -> Result<Value, TransportError> {
        match self.change() {
            Some((cut, term)) => serde_json::to_value(self.deployment.renewal(cut, term))
                .map_err(TransportError::other),
            None => Ok(Value::Null),
        }
    }

    fn asked(&self) -> Vec<(u64, u64)> {
        iter::from_fn(|| self.asked.pop()).collect()
    }

    fn revision(&self, height: u64) -> Revision {
        Revision {
            height,
            root: self.history()[height as usize].module_state_root,
        }
    }
}

impl AcpTransport for Home {
    fn call(
        &self,
        method: &'static str,
        params: Value,
        _max_bytes: usize,
    ) -> BoxFuture<'_, Result<Value, TransportError>> {
        let height = |index: usize| params[index].as_u64().expect("a height");
        let answer = match method {
            "vera_getAncestryProof" => self.proof(height(0), height(1)),
            "vera_getLightBlock" => serde_json::to_value(
                self.deployment
                    .light_block(&self.history()[height(0) as usize]),
            )
            .map_err(TransportError::other),
            // The home proves no committee after epoch 0.
            "vera_getMldsa65CommitteeEvidence" => Ok(Value::Null),
            "vera_getTermHistory" => self.term_history(params[0].as_u64()),
            "vera_getTermCertificate" => self.term_certificate(),
            "vera_getHybridTermCertificate" => Ok(Value::Null),
            "vera_getCurrentRecordProof" => {
                serde_json::to_value(self.deployment.policy_at(self.newest()))
                    .map_err(TransportError::other)
            }
            "vera_getCurrentPrefixProof" => {
                serde_json::to_value(self.deployment.devices_at(self.newest()))
                    .map_err(TransportError::other)
            }
            _ => Err(TransportError::other(method)),
        };
        async move { answer }.boxed()
    }

    fn subscribe_headers(&self) -> BoxFuture<'_, Result<HeaderStream, TransportError>> {
        async { Err(TransportError::other("headers are not used by this test")) }.boxed()
    }
}

fn lineage(home: &Arc<Home>, genesis: &Block) -> (Lineage, ProofClient) {
    let transport: Arc<dyn AcpTransport> = home.clone();
    let schedule = Arc::new(acp_light_client::FollowedSchedule::new(
        home.deployment.schedule(genesis),
        Arc::clone(&transport),
    ));
    let proofs = ProofClient::with_followed_schedule(Arc::clone(&transport), schedule);
    (Lineage::new(transport, genesis.id().0 .0), proofs)
}

/// The first revision is proven from the genesis, a later one from the
/// newest revision proven below it, and one already proven asks nothing.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_revision_is_proven_from_the_newest_anchor_below_it() {
    let deployment = TestHome::new(7);
    let history = deployment.chain(5, 0x11);
    let genesis = history[0].clone();
    let home = Home::new(deployment, vec![history]);
    let (lineage, proofs) = lineage(&home, &genesis);

    assert!(lineage
        .proves(&proofs, home.revision(2))
        .await
        .unwrap()
        .is_some());
    assert_eq!(home.asked(), vec![(0, 2)]);
    assert!(lineage
        .proves(&proofs, home.revision(5))
        .await
        .unwrap()
        .is_some());
    assert_eq!(home.asked(), vec![(2, 5)]);
    assert!(lineage
        .proves(&proofs, home.revision(5))
        .await
        .unwrap()
        .is_some());
    assert_eq!(home.asked(), vec![]);
    assert_eq!(lineage.newest().await, 5);
}

/// Once the home has pruned its first blocks, a revision is still proven
/// from an anchor it retains; one that only the genesis could prove is not
/// yet proven, which is no refusal.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_pruned_home_proves_from_an_anchor_it_retains() {
    let deployment = TestHome::new(7);
    let history = deployment.chain(6, 0x11);
    let genesis = history[0].clone();
    let home = Home::new(deployment, vec![history]);
    let (fresh, _) = lineage(&home, &genesis);
    let (anchored, proofs) = lineage(&home, &genesis);

    assert!(anchored
        .proves(&proofs, home.revision(3))
        .await
        .unwrap()
        .is_some());
    home.floor.store(2, Ordering::SeqCst);
    assert!(anchored
        .proves(&proofs, home.revision(6))
        .await
        .unwrap()
        .is_some());
    assert!(matches!(
        fresh.proves(&proofs, home.revision(6)).await,
        Err(ProviderError::Query(message)) if message.contains("pruned")
    ));
}

/// A revision farther from the genesis than one ancestry proof spans is
/// proven from the newest retained anchor, so the first proof from 0 is no
/// permanent limit.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_revision_beyond_the_genesis_span_is_proven_from_an_anchor() {
    let deployment = TestHome::new(7);
    let history = deployment.chain(7, 0x11);
    let genesis = history[0].clone();
    let home = Home::with_span(deployment, vec![history], 4);
    let (anchored, proofs) = lineage(&home, &genesis);

    assert!(anchored
        .proves(&proofs, home.revision(3))
        .await
        .unwrap()
        .is_some());
    assert!(anchored
        .proves(&proofs, home.revision(6))
        .await
        .unwrap()
        .is_some());
    assert_eq!(home.asked(), vec![(0, 3), (3, 6)]);

    let (fresh, proofs) = lineage(&home, &genesis);
    assert!(matches!(
        fresh.proves(&proofs, home.revision(6)).await,
        Err(ProviderError::Query(message)) if message.contains("span too large")
    ));
}

/// A validly finalized history under the same consensus key that does not
/// hold the configured genesis is refused, whatever it served before.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn another_history_under_the_same_key_is_refused() {
    let deployment = TestHome::new(7);
    let configured = deployment.chain(3, 0x11);
    let mut other = vec![deployment.block(0, B256::ZERO, 0, B256::repeat_byte(0x22))];
    for _ in 0..4 {
        let next = deployment.child(&other[other.len() - 1], 0, B256::repeat_byte(0x22));
        other.push(next);
    }
    let genesis = configured[0].clone();
    let home = Home::new(deployment, vec![configured, other]);
    let (lineage, proofs) = lineage(&home, &genesis);

    assert!(lineage
        .proves(&proofs, home.revision(2))
        .await
        .unwrap()
        .is_some());
    home.serving.store(1, Ordering::SeqCst);
    assert_eq!(
        lineage.proves(&proofs, home.revision(4)).await.unwrap(),
        None
    );
    assert_eq!(home.asked(), vec![(0, 2), (2, 4), (0, 4)]);
}

/// A decodable proof for the wrong chain does not establish another genesis.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_proof_that_verifies_neither_genesis_is_retryable() {
    let deployment = TestHome::new(7);
    let configured = deployment.chain(4, 0x11);
    let mut other = vec![deployment.block(0, B256::ZERO, 0, B256::repeat_byte(0x22))];
    for _ in 0..4 {
        let next = deployment.child(&other[other.len() - 1], 0, B256::repeat_byte(0x22));
        other.push(next);
    }
    let genesis = configured[0].clone();
    let home = Home::new(deployment, vec![configured, other]);
    let (lineage, proofs) = lineage(&home, &genesis);
    home.proof_history.store(1, Ordering::SeqCst);

    let revision = home.revision(4);
    assert!(lineage.proves(&proofs, revision).await.is_err());
    home.proof_history.store(0, Ordering::SeqCst);
    assert!(lineage.proves(&proofs, revision).await.unwrap().is_some());
}

/// A later term whose cut lies below an anchor voids that anchor's block:
/// it is tried, it is not an ancestor, and an older proof decides.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_anchor_a_later_term_voided_refuses_nothing() {
    let deployment = TestHome::new(7);
    // A term is certified against the policy and devices its cut carries.
    let root = deployment.state().root;
    let mut before = vec![deployment.block(0, B256::ZERO, 0, root)];
    for _ in 0..3 {
        let next = deployment.child(&before[before.len() - 1], 0, root);
        before.push(next);
    }
    let mut after = before[..=2].to_vec();
    for _ in 0..2 {
        let next = deployment.child(&after[after.len() - 1], 1, root);
        after.push(next);
    }
    let genesis = before[0].clone();
    let home = Home::new(deployment, vec![before, after]);
    let (lineage, proofs) = lineage(&home, &genesis);

    assert!(lineage
        .proves(&proofs, home.revision(3))
        .await
        .unwrap()
        .is_some());
    home.serving.store(1, Ordering::SeqCst);
    assert_eq!(
        lineage
            .proves(&proofs, home.revision(4))
            .await
            .unwrap()
            .map(|proven| proven.term),
        Some(1)
    );
    assert_eq!(home.asked(), vec![(0, 3), (3, 4), (0, 4)]);
}

/// A read that started while the light client held a lower header does not
/// drop the anchor a later read kept: the held height is asked when the
/// anchor is recorded, so the anchor at the height the light client holds
/// when the read lands survives, and a home that pruned the genesis still
/// proves it.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_read_that_started_earlier_does_not_drop_a_kept_anchor() {
    let deployment = TestHome::new(7);
    let history = deployment.chain(6, 0x11);
    let genesis = history[0].clone();
    let home = Home::new(deployment, vec![history]);
    let (lineage, proofs) = lineage(&home, &genesis);
    let held = Arc::new(AtomicU64::new(3));
    let answered = || Some(held.load(Ordering::SeqCst));

    assert!(lineage
        .proves_keeping(&proofs, home.revision(3), answered)
        .await
        .unwrap()
        .is_some());
    assert!(lineage
        .proves_keeping(&proofs, home.revision(5), answered)
        .await
        .unwrap()
        .is_some());
    // The read at 4 started while the header was at 2 and lands once a
    // later read has moved it to 3: 3 stays an anchor only if the height is
    // read when the anchor is recorded.
    held.store(2, Ordering::SeqCst);
    home.advance.store(Some((Arc::clone(&held), 3)));
    assert!(lineage
        .proves_keeping(&proofs, home.revision(4), answered)
        .await
        .unwrap()
        .is_some());
    home.advance.store(None);

    home.floor.store(1, Ordering::SeqCst);
    assert!(
        lineage
            .proves_keeping(&proofs, home.revision(3), answered)
            .await
            .unwrap()
            .is_some(),
        "the anchor at the height the light client holds is still kept"
    );
}

/// A revision in an epoch whose committee the home has not proven is
/// retryably unavailable, naming the epoch, and never decided.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_home_trust")]
async fn a_revision_in_an_epoch_the_home_has_not_proven_is_unavailable() {
    let deployment = TestHome::with_epoch_length(7, 4);
    let history = deployment.chain(5, 0x11);
    let genesis = history[0].clone();
    let home = Home::new(deployment, vec![history]);
    let (lineage, proofs) = lineage(&home, &genesis);
    // Following the schedule waits on the network runtime's clock, as a
    // read does inside `edge::compat`.
    let error = edge::compat(lineage.proves(&proofs, home.revision(5)))
        .await
        .expect_err("the committee of epoch 1 is not proven");
    assert!(
        matches!(
            &error,
            ProviderError::Unavailable(message)
                if message == "the foreign home's committees are not proven: \
                    the node has no ML-DSA-65 committee evidence for epoch 1"
        ),
        "{error}"
    );
}
