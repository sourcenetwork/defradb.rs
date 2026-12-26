//! The provider against a home double that serves headers, light blocks and
//! ancestry proofs: what it reads once the home's revisions are, or are not,
//! proven to descend from the configured genesis.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use acp_light_client::{GossipHeader, HeaderStream, TransportError};
use futures::channel::mpsc;
use futures::future::BoxFuture;
use futures::{FutureExt as _, StreamExt as _};
use regolith::sync::{Event, Mutex, SegQueue};
use serde_json::Value;
use vera_domain::Block;

use super::*;
use crate::vera_rs::test_home::TestHome;

const ACTOR: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

/// A home that serves `history` by height and refuses permission proofs.
struct Home {
    deployment: TestHome,
    history: Vec<Block>,
    /// The history served from now on, once a test has the home change.
    served: Mutex<Option<Vec<Block>>>,
    /// Work another read does while an ancestry proof is in flight, run
    /// once, before that proof is answered.
    during_proof: Mutex<Option<DuringProof>>,
    headers: Mutex<Option<mpsc::UnboundedReceiver<GossipHeader>>>,
    spans: SegQueue<(u64, u64)>,
    floor: AtomicU64,
    evidence: AtomicUsize,
}

type DuringProof = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

impl Home {
    /// The history served now: the one a test swapped in, or the configured
    /// one.
    fn serving(&self) -> Vec<Block> {
        self.served
            .try_lock()
            .and_then(|held| held.clone())
            .unwrap_or_else(|| self.history.clone())
    }
}

impl AcpTransport for Home {
    fn call(
        &self,
        method: &'static str,
        params: Value,
        _max_bytes: usize,
    ) -> BoxFuture<'_, Result<Value, TransportError>> {
        let height = |index: usize| params[index].as_u64().expect("a height") as usize;
        match method {
            "vera_getLightBlock" => {
                let light = self
                    .serving()
                    .get(height(0))
                    .map(|block| self.deployment.light_block(block));
                async move {
                    let light = light.ok_or_else(|| TransportError::other("no such height"))?;
                    serde_json::to_value(light).map_err(TransportError::other)
                }
                .boxed()
            }
            "vera_getAncestryProof" => {
                let (from, to) = (height(0), height(1));
                self.spans.push((from as u64, to as u64));
                let history = self.serving();
                let floor = self.floor.load(Ordering::SeqCst) as usize;
                let during = self
                    .during_proof
                    .try_lock()
                    .and_then(|mut held| held.take());
                async move {
                    if let Some(during) = during {
                        during().await;
                    }
                    if from < floor {
                        return Err(TransportError::Rpc {
                            method: "vera_getAncestryProof",
                            code: -32000,
                            message: "history pruned".into(),
                        });
                    }
                    let ids: Vec<_> = history[from..to].iter().map(Block::id).collect();
                    let proof = history[from]
                        .ancestry
                        .prove(from as u64, &ids, from as u64)
                        .map_err(TransportError::other)?;
                    serde_json::to_value(proof).map_err(TransportError::other)
                }
                .boxed()
            }
            "vera_getCurrentPermissionProof" => {
                assert_eq!(params[0], "ab".repeat(32));
                self.evidence.fetch_add(1, Ordering::SeqCst);
                async move {
                    Err(TransportError::Rpc {
                        method,
                        code: -32000,
                        message: "no evidence is served by this double".into(),
                    })
                }
                .boxed()
            }
            // The double certifies no term change, so it holds no history.
            "vera_getTermHistory" | "vera_getTermCertificate" | "vera_getHybridTermCertificate" => {
                async move { Ok(Value::Null) }.boxed()
            }
            _ => async move { Err(TransportError::other(method)) }.boxed(),
        }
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
fn history(deployment: &TestHome, genesis_root: u8, length: usize) -> Vec<Block> {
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
    async fn new(history: Vec<Block>, genesis: &Block) -> Self {
        let deployment = TestHome::new(7);
        let schedule = deployment.schedule(genesis);
        let (headers, receiver) = mpsc::unbounded();
        let home = Arc::new(Home {
            deployment,
            history,
            served: Mutex::new(None),
            during_proof: Mutex::new(None),
            headers: Mutex::new(Some(receiver)),
            spans: SegQueue::new(),
            floor: AtomicU64::new(0),
            evidence: AtomicUsize::new(0),
        });
        let provider = ForeignProvider::connect(
            home.clone(),
            schedule,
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
            .verify_access(
                &format!("0x{}", "AB".repeat(32)),
                "users",
                "doc",
                "read",
                ACTOR,
            )
            .await
    }

    fn spans(&self) -> Vec<(u64, u64)> {
        std::iter::from_fn(|| self.home.spans.pop()).collect()
    }
}

/// A home that serves another verified genesis is permanently refused
/// before any permission evidence is requested.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_home_serving_another_history_is_refused_before_any_evidence() {
    let deployment = TestHome::new(7);
    let configured = history(&deployment, 0x0a, 1);
    let other = history(&deployment, 0x0b, 3);
    let fixture = Fixture::new(other, &configured[0]).await;
    fixture.reach(3).await;

    assert!(matches!(
        fixture.decide().await,
        Err(ProviderError::Config(_))
    ));
    assert_eq!(fixture.spans(), vec![]);
    mark_matching(&fixture.provider.served);
    assert_eq!(fixture.provider.decision_state(), None);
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
    let deployment = TestHome::new(7);
    let configured = history(&deployment, 0x0a, 3);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured, &genesis).await;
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
fn history_of(deployment: &TestHome, genesis_root: u8, steps: &[(u64, u64)]) -> Vec<Block> {
    history_at(deployment, genesis_root, 0x11, steps)
}

/// [`history_of`], the children of every step above `child_root` so another
/// history of the deployment has other roots at the same heights.
fn history_at(
    deployment: &TestHome,
    genesis_root: u8,
    child_root: u8,
    steps: &[(u64, u64)],
) -> Vec<Block> {
    let mut blocks = vec![deployment.block(0, B256::ZERO, 0, B256::repeat_byte(genesis_root))];
    for (index, &(term, timestamp)) in steps.iter().enumerate() {
        let parent = &blocks[blocks.len() - 1];
        let mut next = deployment.child(parent, term, B256::repeat_byte(child_root + index as u8));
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
                async move { Ok::<_, ProofReadError>((7u8, revision)) }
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
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let other = history_at(&deployment, 0x0b, 0x31, &[(0, fresh); 3]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), &genesis).await;
    fixture.reach(3).await;

    let (head, _) = fixture.read_at(revision_of(&configured[3])).await;
    assert_eq!(head.expect("the head's own revision counts"), 7);
    fixture.spans();

    // The home serves the other history from now on, and its block at this
    // height is the one the answer is checked against, so only the ancestry
    // that block commits to can tell the two histories apart.
    *fixture.home.served.lock().await = Some(other.clone());
    let (outcome, asked) = fixture.read_at(revision_of(&other[3])).await;
    assert!(
        matches!(outcome, Err(ProviderError::Config(_))),
        "{outcome:?}"
    );
    assert_eq!(asked, 1, "the answer was read before it was checked");
    let spans = fixture.spans();
    assert_eq!(
        spans.last(),
        Some(&(0, 3)),
        "the read proved ancestry from the genesis, and found another: {spans:?}"
    );
    assert_eq!(fixture.provider.served.load(Ordering::Acquire), DIFFERS);
}

/// A home that changes to another history under the same consensus key is
/// refused for good once its ancestry proves a different genesis.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_home_that_changes_to_another_history_is_refused_for_good() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let switched = history_of(&deployment, 0x0b, &[(0, fresh); 3]);
    let fixture = Fixture::new(switched.clone(), &configured[0]).await;
    mark_matching(&fixture.provider.served);
    fixture.reach(3).await;

    let (outcome, asked) = fixture.read_at(revision_of(&switched[3])).await;
    assert!(
        matches!(outcome, Err(ProviderError::Config(_))),
        "{outcome:?}"
    );
    assert_eq!(asked, 0, "the current head already fails the lineage check");
    assert_eq!(fixture.provider.served.load(Ordering::Acquire), DIFFERS);

    let (again, asked) = fixture.read_at(revision_of(&configured[3])).await;
    assert!(matches!(again, Err(ProviderError::Config(_))), "{again:?}");
    assert_eq!(asked, 0, "a refused home is never asked for evidence again");
}

/// A home shown to serve another history while a read is in flight refuses
/// that read, even if the same check had already accepted the home.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_home_that_changes_history_during_a_read_refuses_the_answer() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), &genesis).await;
    mark_matching(&fixture.provider.served);
    fixture.reach(3).await;

    let revision = revision_of(&configured[3]);
    let outcome = fixture
        .provider
        .read("probe", || async {
            fixture.provider.served.store(DIFFERS, Ordering::Release);
            Ok::<_, ProofReadError>((7u8, revision))
        })
        .await;
    assert!(
        matches!(outcome, Err(ProviderError::Config(_))),
        "{outcome:?}"
    );
}

/// An answer at a revision of a later term the home does not certify is
/// refused and never counted: Vera takes a home's block only under its term's
/// certificate.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_answer_in_an_uncertified_term_is_refused_and_never_counts() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh), (1, fresh), (1, fresh)]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), &genesis).await;
    fixture.reach(1).await;

    let (outcome, asked) = fixture.read_at(revision_of(&configured[2])).await;
    assert!(
        matches!(&outcome, Err(ProviderError::Unavailable(message))
            if message.contains("no certificate of term 1")),
        "{outcome:?}"
    );
    assert_eq!(asked, 1, "a refused answer is not asked again");
}

/// A proof at an older root in the current term cannot answer a read.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_answer_at_a_superseded_root_is_asked_again() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let fixture = Fixture::new(configured.clone(), &configured[0]).await;
    fixture.reach(3).await;

    let (outcome, asked) = fixture.read_at(revision_of(&configured[2])).await;
    assert!(matches!(outcome, Err(ProviderError::ProofsOvertaken(_))));
    assert_eq!(asked, REVISION_ATTEMPTS);
}

/// A proof from a newer revision the home proved, above the header the light
/// client holds but in the same term, counts without waiting for the stream.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_answer_at_a_newer_proven_revision_counts() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let fixture = Fixture::new(configured.clone(), &configured[0]).await;
    fixture.reach(2).await;

    let (outcome, asked) = fixture.read_at(revision_of(&configured[3])).await;
    assert!(matches!(outcome, Ok(7)), "{outcome:?} after {asked} asks");
    assert_eq!(asked, 1);
}

/// An answer at a newer revision in the held term keeps the held revision
/// provable, even after the home prunes the genesis and the read asks for
/// the held header again.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_newer_answer_keeps_the_held_revision_readable() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 4]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), &genesis).await;
    fixture.reach(2).await;

    let (first, _) = fixture.read_at(revision_of(&configured[2])).await;
    assert!(matches!(first, Ok(7)), "{first:?}");
    fixture.home.floor.store(1, Ordering::SeqCst);
    let (control, _) = fixture.read_at(revision_of(&configured[2])).await;
    assert!(matches!(control, Ok(7)), "{control:?}");
    let (newer, _) = fixture.read_at(revision_of(&configured[3])).await;
    assert!(matches!(newer, Ok(7)), "{newer:?}");
    fixture.spans();
    let (held, asked) = fixture.read_at(revision_of(&configured[2])).await;
    let held_spans = fixture.spans();
    assert!(
        matches!(held, Ok(7)),
        "the held revision stayed readable after {asked} asks: {held:?}"
    );
    assert_eq!(held_spans, vec![], "the held read asked for ancestry");
    assert_eq!(asked, 1, "the held read itself is answered once");
}

/// A cached owner or proven absence answers without contacting the home at
/// its verified state. Once the root changes the read needs new evidence.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_owner_answer_is_reused_within_its_verified_state() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let fixture = Fixture::new(configured.clone(), &configured[0]).await;
    fixture.reach(2).await;

    let policy = "ab".repeat(32);
    let answer_revision = revision_of(&configured[2]);
    let asked = AtomicUsize::new(0);
    for (doc, owner) in [("live", Some(ACTOR.to_owned())), ("absent", None)] {
        let expected = (owner.is_some(), owner.clone().unwrap_or_default());
        for _ in 0..2 {
            let actual = fixture
                .provider
                .query_object_owner_with(&policy, "users", doc, |_, _, _| {
                    asked.fetch_add(1, Ordering::SeqCst);
                    let owner = owner.clone();
                    async move { Ok((owner, answer_revision)) }
                })
                .await
                .expect("the owner answer is written back and then reused");
            assert_eq!(actual, expected);
        }
    }
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    let status = fixture
        .provider
        .acp_light_client_status()
        .expect("the foreign status");
    assert_eq!(status.owner_cache_entries, 2);
    assert!(status.owner_cache_bytes > 0);
    assert_eq!(status.owner_cache_hits, 2);
    assert_eq!(status.owner_cache_misses, 2);
    fixture.reach(3).await;
    assert!(fixture
        .provider
        .query_object_owner_with(&policy, "users", "live", |_, _, _| async {
            Ok((None, answer_revision))
        })
        .await
        .is_err());
}

/// An answer at a newer revision counts for this read but is not stored under
/// the older state the read requested.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_newer_owner_answer_is_not_cached_under_the_requested_state() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let configured = history_of(&deployment, 0x0a, &[(0, fresh); 3]);
    let fixture = Fixture::new(configured.clone(), &configured[0]).await;
    fixture.reach(2).await;

    let asked = AtomicUsize::new(0);
    let policy = "ab".repeat(32);
    let answer_revision = revision_of(&configured[3]);
    for _ in 0..2 {
        let owner = fixture
            .provider
            .query_object_owner_with(&policy, "users", "doc", |_, _, _| {
                asked.fetch_add(1, Ordering::SeqCst);
                async move { Ok((Some(ACTOR.to_owned()), answer_revision)) }
            })
            .await
            .expect("the newer answer counts for this read");
        assert_eq!(owner, (true, ACTOR.to_owned()));
    }

    assert_eq!(asked.load(Ordering::SeqCst), 2);
    let status = fixture
        .provider
        .acp_light_client_status()
        .expect("the foreign status");
    assert_eq!(status.owner_cache_entries, 0);
    assert_eq!(status.owner_cache_misses, 2);
}

/// An answer at a revision older than the freshness bound is unavailable,
/// even below a fresh head.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn an_answer_at_a_stale_revision_is_unavailable() {
    let deployment = TestHome::new(7);
    let fresh = now();
    let stale = fresh - 3_600;
    let mut configured = history_of(&deployment, 0x0a, &[(0, stale), (0, stale), (0, fresh)]);
    configured[3].module_state_root = configured[2].module_state_root;
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), &genesis).await;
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
    let deployment = TestHome::new(7);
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
    let fixture = Fixture::new(configured, &genesis).await;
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
    let deployment = TestHome::new(7);
    let height = super::observer::ANCHOR_STRIDE as usize + 1;
    let configured = history_of(&deployment, 0x0a, &vec![(0, now()); height]);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured, &genesis).await;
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

/// The observer asks for the held height when it records its anchor, not
/// when its proof starts: when a later read recorded an anchor at the height
/// then held, that anchor is kept, so a home that pruned past it still
/// proves that revision (`ForeignPolicyLineage.tla`,
/// `INV_HeldRevisionProvable`).
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn the_observer_keeps_the_anchor_a_read_recorded_while_it_proved() {
    let deployment = TestHome::new(7);
    let stride = super::observer::ANCHOR_STRIDE as usize;
    // One state root throughout, as empty blocks keep it: the reads below are
    // all answered at the revision the light client holds.
    let configured = history(&deployment, 0x0a, stride + 2);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured.clone(), &genesis).await;

    // The observer is held inside its own proof of the stride height, before
    // it records that anchor.
    let (entered, release) = (Arc::new(Event::new()), Arc::new(Event::new()));
    let (done, go) = (Arc::clone(&entered), Arc::clone(&release));
    *fixture.home.during_proof.lock().await = Some(Arc::new(move || {
        let (done, go) = (Arc::clone(&done), Arc::clone(&go));
        Box::pin(async move {
            done.set();
            go.wait().await;
        })
        .boxed()
    }));
    fixture.reach(stride).await;
    nuclei::time::timeout(Duration::from_secs(5), entered.wait())
        .await
        .expect("the observer entered its proof within 5s");

    // Two reads land at newer revisions while that proof is in flight, the
    // second once the light client holds the first, so it keeps the first's
    // anchor next to its own.
    fixture.reach(stride + 1).await;
    let (at_stride_plus_one, _) = fixture.read_at(revision_of(&configured[stride + 1])).await;
    assert!(
        matches!(at_stride_plus_one, Ok(7)),
        "{at_stride_plus_one:?}"
    );
    fixture.reach(stride + 2).await;
    let (at_stride_plus_two, _) = fixture.read_at(revision_of(&configured[stride + 2])).await;
    assert!(
        matches!(at_stride_plus_two, Ok(7)),
        "{at_stride_plus_two:?}"
    );
    release.set();

    // The observer's proof of the stride height records its anchor last, with
    // the light client holding the newer revision: that revision's anchor
    // must survive it.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while fixture.provider.lineage.recorded() < 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "the observer's proof never recorded its anchor"
        );
        nuclei::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        fixture
            .provider
            .lineage
            .kept()
            .await
            .contains(&(stride as u64 + 1)),
        "the anchor the read recorded at the held height was dropped by a proof that started before it: {:?}",
        fixture.provider.lineage.kept().await
    );

    // The home prunes everything below it, and the revision is still proven
    // from the anchor that was kept.
    fixture
        .home
        .floor
        .store(stride as u64 + 1, Ordering::SeqCst);
    fixture.spans();
    let (outcome, asked) = fixture.read_at(revision_of(&configured[stride + 1])).await;
    assert!(matches!(outcome, Ok(7)), "{outcome:?}");
    assert_eq!(asked, 1);
    assert_eq!(
        fixture.spans(),
        vec![],
        "the kept anchor answers the read with no ancestry proof"
    );
}

/// A record read from the home stays cached while the home's state root is
/// unchanged, however many blocks pass, and no longer once the root changes.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_record_of_the_home_stays_cached_while_its_root_is_unchanged() {
    let deployment = TestHome::new(7);
    let configured = history(&deployment, 0x0a, 1);
    let genesis = configured[0].clone();
    let fixture = Fixture::new(configured, &genesis).await;
    let cache = fixture.provider.light_client.cache();
    let (root, other) = (B256::repeat_byte(0xaa), B256::repeat_byte(0xbb));
    cache.insert("0xpolicy", Some(Arc::from(&b"record"[..])), 100, root);

    assert!(cache.get("0xpolicy", 10_100, root).is_some());
    assert!(cache.get("0xpolicy", 10_100, other).is_none());
}
