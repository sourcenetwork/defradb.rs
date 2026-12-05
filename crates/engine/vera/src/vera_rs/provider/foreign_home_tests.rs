//! The provider against a home double that serves headers, light blocks and
//! ancestry proofs: what it reads once the home's revisions are, or are not,
//! proven to descend from the configured genesis.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use acp_light_client::{GossipHeader, HeaderStream, TransportError};
use futures::channel::mpsc;
use futures::future::BoxFuture;
use futures::{FutureExt as _, StreamExt as _};
use regolith::sync::{Mutex, SegQueue};
use serde_json::Value;
use vera_domain::testing::TestDeployment;
use vera_domain::Block;

use super::*;

const ACTOR: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

/// A home that serves `history` by height, except a first block of another
/// history when it has one, and refuses every permission proof.
struct Home {
    deployment: TestDeployment,
    history: Vec<Block>,
    first: Option<Block>,
    headers: Mutex<Option<mpsc::UnboundedReceiver<GossipHeader>>>,
    spans: SegQueue<(u64, u64)>,
    evidence: AtomicUsize,
}

impl AcpTransport for Home {
    fn call(
        &self,
        method: &'static str,
        params: Value,
        _max_bytes: usize,
    ) -> BoxFuture<'_, Result<Value, TransportError>> {
        let height = |index: usize| params[index].as_u64().expect("a height") as usize;
        let answer = match method {
            "vera_getLightBlock" => {
                let block = match (&self.first, height(0)) {
                    (Some(first), 1) => first,
                    (_, at) => &self.history[at],
                };
                serde_json::to_value(self.deployment.light_block(block))
                    .map_err(TransportError::other)
            }
            "vera_getAncestryProof" => {
                let (from, to) = (height(0), height(1));
                self.spans.push((from as u64, to as u64));
                let ids: Vec<_> = self.history[from..to].iter().map(Block::id).collect();
                self.history[from]
                    .ancestry
                    .prove(from as u64, &ids, from as u64)
                    .map_err(TransportError::other)
                    .and_then(|proof| serde_json::to_value(proof).map_err(TransportError::other))
            }
            "vera_getCurrentPermissionProof" => {
                self.evidence.fetch_add(1, Ordering::SeqCst);
                Err(TransportError::Rpc {
                    method,
                    code: -32000,
                    message: "no evidence is served by this double".into(),
                })
            }
            _ => Err(TransportError::other(method)),
        };
        async move { answer }.boxed()
    }

    fn subscribe_headers(&self) -> BoxFuture<'_, Result<HeaderStream, TransportError>> {
        let headers = self.headers.try_lock().and_then(|mut held| held.take());
        async move {
            let headers = headers.ok_or_else(|| TransportError::other("already subscribed"))?;
            Ok(headers.map(Ok).boxed())
        }
        .boxed()
    }
}

struct Quiet;

impl HomeStateListener for Quiet {
    fn state_changed(&self) {}
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

/// The blocks at heights `0..=length` of one history, finalized now.
fn history(deployment: &TestDeployment, genesis_root: u8, length: usize) -> Vec<Block> {
    let mut blocks = vec![deployment.block(0, B256::ZERO, 0, B256::repeat_byte(genesis_root))];
    for _ in 0..length {
        let mut next = deployment.child(&blocks[blocks.len() - 1], 0, B256::repeat_byte(0x11));
        next.timestamp = now();
        blocks.push(next);
    }
    blocks
}

struct Fixture {
    home: Arc<Home>,
    headers: mpsc::UnboundedSender<GossipHeader>,
    provider: ForeignProvider,
}

impl Fixture {
    async fn new(history: Vec<Block>, first: Option<Block>, genesis: &Block) -> Self {
        let deployment = TestDeployment::new(7);
        let key = hex::encode(commonware_codec::Encode::encode(&deployment.key()));
        let (headers, receiver) = mpsc::unbounded();
        let home = Arc::new(Home {
            deployment,
            history,
            first,
            headers: Mutex::new(Some(receiver)),
            spans: SegQueue::new(),
            evidence: AtomicUsize::new(0),
        });
        let provider = ForeignProvider::connect(
            home.clone(),
            &key,
            genesis.id().0 .0,
            Arc::new(Quiet),
            &edge::testing::edge(),
        )
        .await
        .expect("provider");
        Self {
            home,
            headers,
            provider,
        }
    }

    /// Announces the block at `height` and waits until the light client
    /// verified it.
    async fn reach(&self, height: usize) {
        let header = GossipHeader::from_block(&self.home.history[height], 1, 0);
        self.headers.unbounded_send(header).expect("header stream");
        let light_client = Arc::clone(&self.provider.light_client);
        edge::compat(async move {
            light_client
                .wait_for_height(height as u64, Duration::from_secs(10))
                .await
        })
        .await
        .expect("the light client verifies the announced block");
    }

    async fn decide(&self) -> Result<bool, ProviderError> {
        self.provider
            .verify_access("ab".repeat(32).as_str(), "users", "doc", "read", ACTOR)
            .await
    }

    fn spans(&self) -> Vec<(u64, u64)> {
        std::iter::from_fn(|| self.home.spans.pop()).collect()
    }
}

/// A transport that serves the configured deployment's first block but
/// another history's finalized revisions under the same key is refused,
/// and stays refused, before any evidence is asked for.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_home_serving_another_history_is_refused_before_any_evidence() {
    let deployment = TestDeployment::new(7);
    let configured = history(&deployment, 0x0a, 1);
    let other = history(&deployment, 0x0b, 3);
    let fixture = Fixture::new(other, Some(configured[1].clone()), &configured[0]).await;
    fixture.reach(3).await;

    assert!(matches!(
        fixture.decide().await,
        Err(ProviderError::Config(_))
    ));
    assert_eq!(fixture.spans(), vec![(0, 3)]);
    assert!(matches!(
        fixture.decide().await,
        Err(ProviderError::Config(_))
    ));
    assert_eq!(fixture.spans(), vec![]);
    assert_eq!(fixture.home.evidence.load(Ordering::SeqCst), 0);
}

/// A home whose revisions descend from the configured genesis is asked for
/// its evidence, and each later revision is proven from the one before.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_home_on_the_configured_history_is_read_at_each_new_revision() {
    let deployment = TestDeployment::new(7);
    let configured = history(&deployment, 0x0a, 3);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured, None, &genesis).await;
    fixture.reach(2).await;

    assert!(matches!(
        fixture.decide().await,
        Err(ProviderError::Query(_))
    ));
    assert_eq!(fixture.home.evidence.load(Ordering::SeqCst), 1);
    fixture.reach(3).await;
    assert!(matches!(
        fixture.decide().await,
        Err(ProviderError::Query(_))
    ));
    assert_eq!(fixture.home.evidence.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.spans(), vec![(0, 2), (2, 3)]);
}

/// The blocks at heights `0..=steps.len()` of one history, each above the
/// genesis in the term and finalized at the time its step names.
fn history_of(deployment: &TestDeployment, genesis_root: u8, steps: &[(u64, u64)]) -> Vec<Block> {
    let mut blocks = vec![deployment.block(0, B256::ZERO, 0, B256::repeat_byte(genesis_root))];
    for (index, &(term, timestamp)) in steps.iter().enumerate() {
        let parent = &blocks[blocks.len() - 1];
        let mut next = deployment.child(parent, term, B256::repeat_byte(0x11 + index as u8));
        next.timestamp = timestamp;
        blocks.push(next);
    }
    blocks
}

impl Fixture {
    /// Runs [`ForeignProvider::read`] with a read answered at `revision`,
    /// counting how often it was asked.
    async fn read_at(&self, revision: Revision) -> (Result<u8, ProviderError>, usize) {
        let asked = AtomicUsize::new(0);
        let outcome = self
            .provider
            .read("probe", || {
                asked.fetch_add(1, Ordering::SeqCst);
                async move { Ok::<_, ReadError>((7u8, revision)) }
            })
            .await;
        (outcome, asked.load(Ordering::SeqCst))
    }
}

fn revision_of(block: &Block) -> Revision {
    Revision {
        height: block.height,
        root: block.module_state_root,
    }
}

/// An answer counts at the revision it was answered at, not at the head: a
/// read answered at a revision of another history under the same key, while
/// the head stays on the configured one, never counts.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_answer_at_another_historys_revision_never_counts() {
    let deployment = TestDeployment::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let other = history_of(&deployment, 0x0b, &[(0, fresh), (0, fresh), (0, fresh)])
        .into_iter()
        .map(|mut block| {
            block.module_state_root = B256::repeat_byte(0x7f);
            block
        })
        .collect::<Vec<_>>();
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), None, &genesis).await;
    fixture.reach(3).await;

    let (head, _) = fixture.read_at(revision_of(&configured[3])).await;
    assert_eq!(head.expect("the head's own revision counts"), 7);
    let (outcome, _) = fixture.read_at(revision_of(&other[2])).await;
    assert!(
        matches!(
            outcome,
            Err(ProviderError::Unavailable(_) | ProviderError::Config(_))
        ),
        "{outcome:?}"
    );
}

/// An answer at a revision of another term than the one the light client
/// holds is overtaken: asked again, at most `TERM_ATTEMPTS` times, and never
/// counted.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_answer_in_another_term_is_asked_again_and_never_counts() {
    let deployment = TestDeployment::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh), (1, fresh), (1, fresh)]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), None, &genesis).await;
    fixture.reach(1).await;

    let (outcome, asked) = fixture.read_at(revision_of(&configured[2])).await;
    assert!(
        matches!(outcome, Err(ProviderError::ProofsOvertaken(_))),
        "{outcome:?}"
    );
    assert_eq!(asked, TERM_ATTEMPTS);
}

/// An answer at a revision older than the freshness bound is unavailable,
/// even below a fresh head.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_answer_at_a_stale_revision_is_unavailable() {
    let deployment = TestDeployment::new(7);
    let fresh = now();
    let stale = fresh - 3_600;
    let configured = history_of(&deployment, 0x0a, &[(0, stale), (0, stale), (0, fresh)]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), None, &genesis).await;
    fixture.reach(3).await;

    let (outcome, _) = fixture.read_at(revision_of(&configured[2])).await;
    assert!(
        matches!(&outcome, Err(ProviderError::Unavailable(message)) if message.contains("freshness")),
        "{outcome:?}"
    );
}

/// A cached policy record at the current state root counts at the fresh
/// height, even when the block it was verified at is older than the bound.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_cached_record_at_an_unchanged_root_is_read_at_the_fresh_height() {
    let deployment = TestDeployment::new(7);
    let stale = now() - 3_600;
    let mut configured = vec![deployment.block(0, B256::ZERO, 0, B256::repeat_byte(0x0a))];
    for timestamp in [stale, stale, now(), now()] {
        let mut next = deployment.child(
            configured.last().expect("genesis"),
            0,
            B256::repeat_byte(0x11),
        );
        next.timestamp = timestamp;
        configured.push(next);
    }
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured, None, &genesis).await;
    fixture.reach(4).await;

    let policy_id = "ab".repeat(32);
    let key = acp_light_client::cache::keys::policy_key(&policy_id);
    let key = acp_light_client::cache::keys::hex_encode_key(&key);
    fixture
        .provider
        .light_client
        .cache()
        .insert(&key, None, 2, B256::repeat_byte(0x11));

    let outcome = fixture.provider.query_policy(&policy_id).await;
    match outcome {
        Ok(None) => {}
        Ok(Some(_)) => panic!("the absent policy was reported as present"),
        Err(error) => panic!("the cached record at the current root was not read: {error:?}"),
    }
}

/// The observer proves a head once it is `ANCHOR_STRIDE` above the newest
/// proven revision, with no read asking for it, so a route nobody reads
/// from stays within the home's retained history.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn the_observer_keeps_an_unread_home_provable() {
    let deployment = TestDeployment::new(7);
    let height = super::observer::ANCHOR_STRIDE as usize + 1;
    let configured = history_of(&deployment, 0x0a, &vec![(0, now()); height]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured, None, &genesis).await;
    fixture.reach(height).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while fixture.provider.lineage.newest().await < height as u64 {
        assert!(
            std::time::Instant::now() < deadline,
            "the observer never proved the head"
        );
        nuclei::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fixture.home.evidence.load(Ordering::SeqCst), 0);
}

/// A record read from the home stays cached while the home's state root is
/// unchanged, however many blocks pass, and no longer once the root changes.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_record_of_the_home_stays_cached_while_its_root_is_unchanged() {
    let deployment = TestDeployment::new(7);
    let configured = history(&deployment, 0x0a, 1);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured, None, &genesis).await;
    let cache = fixture.provider.light_client.cache();
    let (root, other) = (B256::repeat_byte(0xaa), B256::repeat_byte(0xbb));
    cache.insert("0xpolicy", Some(Arc::from(&b"record"[..])), 100, root);

    assert!(cache.get("0xpolicy", 10_100, root).is_some());
    assert!(cache.get("0xpolicy", 10_100, other).is_none());
}
