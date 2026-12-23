use std::cell::{Cell, RefCell};
use std::error::Error;
use std::time::Duration;

use acp_light_client::TransportError;
use inputs::Jitter;
use regolith::sync::{Event, Mutex};

use super::{
    initial_state_with, verified, verified_within, Pace, Startup, ATTEMPTS, BUSY, BUSY_PATIENCE,
    BUSY_PAUSE, STARTUP_PAUSE_CAP,
};

/// More than the late answers below take to give way.
const PATIENT: Duration = Duration::from_secs(10);
/// Late answers that never give way.
const LATE_ANSWERS: usize = 4;
/// How long a node takes to answer busy when it waits out its whole
/// evidence deadline.
const NODE_DEADLINE: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("{0}")]
    Message(&'static str),
    #[error(transparent)]
    Transport(TransportError),
    #[error("deserializing the proof")]
    Context(#[source] TransportError),
    #[error(transparent)]
    Provider(crate::ProviderError),
}

impl AsRef<dyn Error + Send + Sync> for Failure {
    fn as_ref(&self) -> &(dyn Error + Send + Sync + 'static) {
        match self {
            Self::Transport(error) => error,
            Self::Provider(error) => error,
            _ => self,
        }
    }
}

const REFUSAL: &str = "ACP state changed during verification; retry the request";
const DECISION_REFUSAL: &str = "ACP state changed during decision verification; retry the request";

/// A clock that moves only when a read takes time or a pause is slept, with
/// pauses drawn from a seeded jitter.
struct TestPace {
    now: Cell<Duration>,
    jitter: Jitter,
    slept: RefCell<Vec<Duration>>,
    asked_at: RefCell<Vec<Duration>>,
    /// When the next fresh revision arrives, if one does.
    fresh_at: Cell<Option<Duration>>,
    waited: RefCell<Vec<Duration>>,
}

impl TestPace {
    fn new(seed: u64) -> Self {
        Self {
            now: Cell::new(Duration::ZERO),
            jitter: Jitter::new(seed),
            slept: RefCell::new(Vec::new()),
            asked_at: RefCell::new(Vec::new()),
            fresh_at: Cell::new(None),
            waited: RefCell::new(Vec::new()),
        }
    }

    /// One request that takes `took` to come back.
    fn ask(&self, took: Duration) {
        self.asked_at.borrow_mut().push(self.now.get());
        self.now.set(self.now.get() + took);
    }

    fn slept(&self) -> Vec<Duration> {
        self.slept.borrow().clone()
    }

    fn asked_at(&self) -> Vec<Duration> {
        self.asked_at.borrow().clone()
    }
}

impl Pace for TestPace {
    fn elapsed(&self) -> Duration {
        self.now.get()
    }

    fn pause(&self) -> Duration {
        self.jitter.pause(BUSY_PAUSE)
    }

    async fn sleep(&self, pause: Duration) {
        self.slept.borrow_mut().push(pause);
        self.now.set(self.now.get() + pause);
    }

    async fn fresh(&self, within: Duration) -> bool {
        self.waited.borrow_mut().push(within);
        let now = self.now.get();
        match self.fresh_at.get() {
            Some(at) if at <= now + within => {
                self.now.set(at.max(now));
                true
            }
            _ => {
                self.now.set(now + within);
                false
            }
        }
    }
}

const STALE: &str = "verified revision is stale; wait for a fresh finalized revision";

fn refused(message: &'static str) -> Failure {
    Failure::Message(message)
}

/// The node's answer that the evidence a read asks for is not ready yet,
/// as the light client reports it: wrapped in the context of its read.
fn late() -> Failure {
    Failure::Context(TransportError::Rpc {
        method: "vera_getCurrentRecordProof",
        code: -32002,
        message: "current record evidence deadline exceeded".into(),
    })
}

fn answered(outcome: Result<usize, Failure>) -> Option<usize> {
    outcome.ok()
}

/// Asks a node that answers busy every time, each answer taking `took`,
/// until the read's patience is spent.
async fn always_busy(pace: &TestPace, patience: Duration, took: Duration) -> Result<(), Failure> {
    verified_within(patience, pace, || {
        pace.ask(took);
        async { Err(late()) }
    })
    .await
}

#[nuclei::test]
async fn a_read_the_chain_overtook_is_asked_again_until_answered() {
    let asked = Cell::new(0);
    let heads = super::super::transport_tests::silent_heads().await;
    let outcome = verified(&heads, || {
        asked.set(asked.get() + 1);
        let ask = asked.get();
        async move {
            if ask < ATTEMPTS {
                Err(refused(REFUSAL))
            } else {
                Ok(ask)
            }
        }
    })
    .await;
    assert_eq!(answered(outcome), Some(ATTEMPTS));
    assert_eq!(asked.get(), ATTEMPTS);
}

#[nuclei::test]
async fn a_decision_the_chain_overtook_is_asked_again() {
    let asked = Cell::new(0);
    let heads = super::super::transport_tests::silent_heads().await;
    let outcome = verified(&heads, || {
        asked.set(asked.get() + 1);
        let ask = asked.get();
        async move {
            if ask == 1 {
                Err(refused(DECISION_REFUSAL))
            } else {
                Ok(ask)
            }
        }
    })
    .await;
    assert_eq!(answered(outcome), Some(2));
}

#[nuclei::test]
async fn a_read_overtaken_at_every_ask_returns_the_refusal_after_the_last() {
    let asked = Cell::new(0);
    let heads = super::super::transport_tests::silent_heads().await;
    let outcome: Result<(), _> = verified(&heads, || {
        asked.set(asked.get() + 1);
        async { Err(refused(REFUSAL)) }
    })
    .await;
    assert_eq!(outcome.unwrap_err().to_string(), REFUSAL);
    assert_eq!(asked.get(), ATTEMPTS);
}

#[nuclei::test]
async fn any_other_error_is_returned_at_the_first_ask() {
    let asked = Cell::new(0);
    let heads = super::super::transport_tests::silent_heads().await;
    let outcome: Result<(), _> = verified(&heads, || {
        asked.set(asked.get() + 1);
        async { Err(refused("no verified finalized state available")) }
    })
    .await;
    assert_eq!(
        outcome.unwrap_err().to_string(),
        "no verified finalized state available"
    );
    assert_eq!(asked.get(), 1);
}

/// A node error other than its busy code is the node's answer, returned at
/// once.
#[nuclei::test]
async fn another_node_error_is_returned_at_the_first_ask() {
    let asked = Cell::new(0);
    let heads = super::super::transport_tests::silent_heads().await;
    let outcome: Result<(), _> = verified(&heads, || {
        asked.set(asked.get() + 1);
        async {
            Err(Failure::Transport(TransportError::Rpc {
                method: "vera_getCurrentRecordProof",
                code: -32602,
                message: "invalid params".into(),
            }))
        }
    })
    .await;
    assert!(outcome.is_err());
    assert_eq!(asked.get(), 1);
}

/// On the wall clock too, a busy answer is asked again after a pause and the
/// read ends with the answer that follows.
#[nuclei::test]
async fn a_read_the_node_answered_late_once_is_answered_on_the_wall_clock() {
    let asked = Cell::new(0);
    let heads = super::super::transport_tests::silent_heads().await;
    let outcome = verified(&heads, || {
        asked.set(asked.get() + 1);
        let ask = asked.get();
        async move {
            if ask == 1 {
                Err(late())
            } else {
                Ok(ask)
            }
        }
    })
    .await;
    assert_eq!(answered(outcome), Some(2));
}

/// Evidence the node could not give in time is asked for again, and the
/// read ends with the answer that follows.
#[nuclei::test]
async fn a_read_the_node_answered_late_is_asked_again_until_answered() {
    let pace = TestPace::new(1);
    let asked = Cell::new(0);
    let outcome = verified_within(PATIENT, &pace, || {
        asked.set(asked.get() + 1);
        let ask = asked.get();
        async move {
            if ask <= LATE_ANSWERS {
                Err(late())
            } else {
                Ok(ask)
            }
        }
    })
    .await;
    assert_eq!(answered(outcome), Some(LATE_ANSWERS + 1));
    assert_eq!(pace.slept().len(), LATE_ANSWERS);
}

/// Two readers the node turned away together draw different pauses, each
/// between half of the pause and all of it, so they do not come back in
/// step.
#[nuclei::test]
async fn busy_retries_of_two_readers_are_spread() {
    let first = TestPace::new(1);
    let second = TestPace::new(2);
    let patience = BUSY_PAUSE * 8;
    assert!(always_busy(&first, patience, Duration::ZERO).await.is_err());
    assert!(always_busy(&second, patience, Duration::ZERO)
        .await
        .is_err());

    let (first, second) = (first.slept(), second.slept());
    assert!(
        first.len() >= 8 && second.len() >= 8,
        "{first:?} {second:?}"
    );
    for pause in first.iter().chain(&second) {
        assert!(
            *pause >= BUSY_PAUSE / 2 && *pause <= BUSY_PAUSE,
            "{pause:?}"
        );
    }
    assert!(
        first.iter().zip(&second).all(|(one, other)| one != other),
        "{first:?} {second:?}"
    );
}

/// A node that stays busy is asked again only while the read's patience
/// lasts: no ask starts past it, the pauses sum to less than it, and the
/// node's last answer is the read's error.
#[nuclei::test]
async fn busy_retries_stay_within_patience() {
    let took = Duration::from_millis(10);
    let pace = TestPace::new(3);
    let outcome = always_busy(&pace, BUSY_PATIENCE, took).await;

    assert!(super::busy(outcome.unwrap_err().as_ref()));
    let asked_at = pace.asked_at();
    assert!(
        asked_at.iter().all(|at| *at < BUSY_PATIENCE),
        "{asked_at:?}"
    );
    assert!(pace.slept().iter().sum::<Duration>() < BUSY_PATIENCE);
    assert!(pace.elapsed() < BUSY_PATIENCE + took);
    assert!(pace.elapsed() + BUSY_PAUSE >= BUSY_PATIENCE);
    let fewest = (BUSY_PATIENCE.as_millis() / (BUSY_PAUSE + took).as_millis()) as usize;
    assert!(asked_at.len() >= fewest, "{}", asked_at.len());
}

/// A node that takes its whole deadline to answer busy spends the read's
/// patience in far fewer asks: the requests' own time counts, and the read
/// ends with the busy answer before a pause could carry it past patience.
#[nuclei::test]
async fn a_slow_busy_node_spends_patience_early() {
    let slow = TestPace::new(4);
    let outcome = always_busy(&slow, BUSY_PATIENCE, NODE_DEADLINE).await;
    assert!(super::busy(outcome.unwrap_err().as_ref()));

    let asked_at = slow.asked_at();
    assert!((13..=15).contains(&asked_at.len()), "{asked_at:?}");
    assert!(
        asked_at.iter().all(|at| *at < BUSY_PATIENCE),
        "{asked_at:?}"
    );
    assert!(slow.elapsed() < BUSY_PATIENCE + NODE_DEADLINE);

    let fast = TestPace::new(4);
    assert!(always_busy(&fast, BUSY_PATIENCE, Duration::ZERO)
        .await
        .is_err());
    assert!(asked_at.len() * 8 < fast.asked_at().len());
}

/// The two kinds of asking again are counted apart: late answers do not use
/// an ask an overtaken one would need, nor the other way round.
#[nuclei::test]
async fn late_and_overtaken_answers_are_counted_apart() {
    let pace = TestPace::new(5);
    let asked = Cell::new(0);
    let outcome = verified_within(PATIENT, &pace, || {
        asked.set(asked.get() + 1);
        let ask = asked.get();
        async move {
            match ask {
                ask if ask <= LATE_ANSWERS => Err(late()),
                ask if ask < LATE_ANSWERS + ATTEMPTS => Err(refused(REFUSAL)),
                ask => Ok(ask),
            }
        }
    })
    .await;
    assert_eq!(answered(outcome), Some(LATE_ANSWERS + ATTEMPTS));
}

/// A read refused for a stale revision waits for the next one and is asked
/// again when it arrives within the patience.
#[nuclei::test]
async fn a_read_at_a_stale_revision_waits_for_the_next_and_is_answered() {
    let pace = TestPace::new(4);
    pace.fresh_at.set(Some(Duration::from_secs(12)));
    let asked = Cell::new(0);
    let outcome = verified_within(BUSY_PATIENCE, &pace, || {
        asked.set(asked.get() + 1);
        let ask = asked.get();
        pace.ask(Duration::from_millis(10));
        async move {
            if ask == 1 {
                Err(refused(STALE))
            } else {
                Ok(ask)
            }
        }
    })
    .await;
    assert_eq!(answered(outcome), Some(2));
    assert_eq!(pace.waited.borrow().len(), 1);
    assert_eq!(pace.asked_at()[1], Duration::from_secs(12));
}

/// When no fresh revision arrives within the patience the stale refusal is
/// the read's outcome: nothing is answered at the stale revision.
#[nuclei::test]
async fn a_read_at_a_stale_revision_fails_once_the_patience_is_spent() {
    let pace = TestPace::new(5);
    let asked = Cell::new(0);
    let outcome: Result<usize, Failure> = verified_within(BUSY_PATIENCE, &pace, || {
        asked.set(asked.get() + 1);
        pace.ask(Duration::from_millis(10));
        async { Err(refused(STALE)) }
    })
    .await;
    assert_eq!(outcome.unwrap_err().to_string(), STALE);
    assert_eq!(asked.get(), 1, "asked once, then waited out");
    assert_eq!(pace.elapsed(), BUSY_PATIENCE);
}

#[test]
fn a_late_read_is_told_from_a_wrong_one() {
    let busy = Failure::Transport(TransportError::Rpc {
        method: "vera_getCurrentRecordProof",
        code: BUSY,
        message: "current record evidence deadline exceeded".into(),
    });
    assert!(super::late(&busy));
    let overtaken = refused(REFUSAL);
    assert!(super::late(&overtaken));
    let stale = refused(STALE);
    assert!(super::late(&stale));
    let answered = Failure::Transport(TransportError::Rpc {
        method: "vera_getCurrentRecordProof",
        code: -32000,
        message: "no such policy".into(),
    });
    assert!(!super::late(&answered));
    let unverified = refused("proof does not verify");
    assert!(!super::late(&unverified));

    // A server-controlled JSON-RPC error containing the overtaken phrase must
    // NOT be classified as overtaken or late.
    let spoofed_rpc = Failure::Transport(TransportError::Rpc {
        method: "vera_getCurrentRecordProof",
        code: -32000,
        message: REFUSAL.to_owned(),
    });
    assert!(!super::overtaken(&spoofed_rpc));
    assert!(!super::late(&spoofed_rpc));

    // Wrapping `ProviderError::Query` around the text does not start with
    // OVERTAKEN and must not trigger overtaken either (only explicit
    // `ProofsOvertaken` or unwrapped light-client errors do).
    let query_wrapped = Failure::Provider(crate::ProviderError::Query(REFUSAL.to_owned()));
    assert!(!super::overtaken(&query_wrapped));

    let boxed_busy = Failure::Transport(TransportError::Rpc {
        method: "vera_getCurrentPolicyPrefixProof",
        code: BUSY,
        message: "busy".into(),
    });
    let boxed_busy = super::ProofReadError::report(boxed_busy);
    assert!(super::busy(boxed_busy.as_ref()));
    assert!(super::late(&boxed_busy));
}

struct RecordingCacheSync {
    head: Option<super::ObservedHead>,
    certified_term: u64,
    invalidated_with: RefCell<Vec<alloy_primitives::B256>>,
}

impl super::RootCacheSync for RecordingCacheSync {
    fn head(&self) -> Option<super::ObservedHead> {
        self.head
    }

    fn certified_term(&self) -> u64 {
        self.certified_term
    }

    fn invalidate_stale(&self, current_root: alloy_primitives::B256) {
        self.invalidated_with.borrow_mut().push(current_root);
    }
}

#[test]
fn reconcile_overtaken_root_uses_head_when_already_caught_up_and_handles_terms() {
    use alloy_primitives::B256;

    let r_old = B256::repeat_byte(1);
    let r_found = B256::repeat_byte(2);
    let r_head = B256::repeat_byte(3);

    // Header chain already ahead of `found_height`: invalidate against head.
    let caught_up = RecordingCacheSync {
        head: Some(super::ObservedHead {
            height: 12,
            term: 0,
            module_state_root: r_head,
        }),
        certified_term: 0,
        invalidated_with: RefCell::new(Vec::new()),
    };
    super::reconcile_overtaken_root(&caught_up, 10, r_found, 11, Some(0));
    assert_eq!(*caught_up.invalidated_with.borrow(), vec![r_head]);

    // Newer term with lower height evicts stale entries from the voided term.
    let newer_term = RecordingCacheSync {
        head: Some(super::ObservedHead {
            height: 100,
            term: 0,
            module_state_root: r_old,
        }),
        certified_term: 0,
        invalidated_with: RefCell::new(Vec::new()),
    };
    super::reconcile_overtaken_root(&newer_term, 100, r_found, 92, Some(1));
    assert_eq!(*newer_term.invalidated_with.borrow(), vec![r_found]);

    // Same-height term switch (found_height == expected_height) evicts stale
    // entries from the old term.
    let same_height_term_switch = RecordingCacheSync {
        head: Some(super::ObservedHead {
            height: 100,
            term: 0,
            module_state_root: r_old,
        }),
        certified_term: 0,
        invalidated_with: RefCell::new(Vec::new()),
    };
    super::reconcile_overtaken_root(&same_height_term_switch, 100, r_found, 100, Some(1));
    assert_eq!(
        *same_height_term_switch.invalidated_with.borrow(),
        vec![r_found]
    );

    // Just-voided head (`head = None` after `term::adopt`, `certified_term = 1`)
    // receiving a Term-1 proof at a lower height still evicts stale Term-0 cache.
    let voided_head = RecordingCacheSync {
        head: None,
        certified_term: 1,
        invalidated_with: RefCell::new(Vec::new()),
    };
    super::reconcile_overtaken_root(&voided_head, 100, r_found, 92, Some(1));
    assert_eq!(*voided_head.invalidated_with.borrow(), vec![r_found]);

    // Stale proof from an earlier voided term preserves the newer term's head.
    let voided = RecordingCacheSync {
        head: Some(super::ObservedHead {
            height: 92,
            term: 1,
            module_state_root: r_found,
        }),
        certified_term: 1,
        invalidated_with: RefCell::new(Vec::new()),
    };
    super::reconcile_overtaken_root(&voided, 92, r_old, 100, Some(0));
    assert_eq!(*voided.invalidated_with.borrow(), vec![r_found]);
}

/// A startup script: the stream waits on `stream_gate`, each challenge up to
/// `refusals` fails at once, the next waits on `success_gate`, and sleeps
/// record the drawn pause without waiting. Seeded jitter makes the draws
/// repeatable.
struct ScriptedStartup {
    stream_ok: bool,
    refusals: usize,
    stream_gate: Event,
    success_gate: Event,
    succeeded: Event,
    challenges: std::sync::atomic::AtomicUsize,
    pauses: Mutex<Vec<Duration>>,
    jitter: Jitter,
}

impl ScriptedStartup {
    fn new(seed: u64, refusals: usize, stream_ok: bool) -> Self {
        Self {
            stream_ok,
            refusals,
            stream_gate: Event::new(),
            success_gate: Event::new(),
            succeeded: Event::new(),
            challenges: std::sync::atomic::AtomicUsize::new(0),
            pauses: Mutex::new(Vec::new()),
            jitter: Jitter::new(seed),
        }
    }

    fn challenges(&self) -> usize {
        self.challenges.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn pauses(&self) -> Vec<Duration> {
        self.pauses.try_lock().expect("uncontended").clone()
    }
}

impl Startup for ScriptedStartup {
    async fn wait_for_height(&self, _deadline: Duration) -> Result<(), String> {
        self.stream_gate.wait().await;
        if self.stream_ok {
            Ok(())
        } else {
            Err("timeout waiting for height 1 (current: 0)".into())
        }
    }

    async fn refresh_local_home(&self) -> Result<(), String> {
        let challenge = self
            .challenges
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if challenge <= self.refusals {
            return Err("head evidence is not ready".into());
        }
        self.success_gate.wait().await;
        self.succeeded.set();
        Ok(())
    }

    async fn sleep(&self, pause: Duration) {
        self.pauses.try_lock().expect("uncontended").push(pause);
    }

    fn pause(&self, full: Duration) -> Duration {
        self.jitter.pause(full)
    }
}

/// The pauses the backoff draws for `refusals` consecutive failures and the
/// full pause each was drawn from.
fn expected_pauses(seed: u64, refusals: usize) -> Vec<(Duration, Duration)> {
    let jitter = Jitter::new(seed);
    let mut full = BUSY_PAUSE;
    let mut expected = Vec::new();
    for _ in 0..refusals {
        expected.push((jitter.pause(full), full));
        full = (full * 2).min(STARTUP_PAUSE_CAP);
    }
    expected
}

/// A missed startup challenge is asked again after a jittered, doubling pause
/// capped at two seconds, and the local witness ends the startup once it
/// answers, while the header stream is still silent.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_idle_home")]
async fn missed_startup_challenges_back_off_and_the_local_witness_ends_the_race() {
    const REFUSALS: usize = 6;
    let seed = 7;
    let script = ScriptedStartup::new(seed, REFUSALS, false);
    let mut startup = Box::pin(initial_state_with(&script, true, Duration::from_secs(5)));
    // One poll runs the refused challenges and sleeps synchronously, then
    // stops at the gate holding the answering challenge; a stream-only
    // startup stays pending on its own gate.
    assert!(
        futures::poll!(startup.as_mut()).is_pending(),
        "the startup waits for the answering challenge"
    );
    assert_eq!(script.challenges(), REFUSALS + 1);
    let expected = expected_pauses(seed, REFUSALS);
    assert_eq!(
        script.pauses(),
        expected.iter().map(|(drawn, _)| *drawn).collect::<Vec<_>>()
    );
    let fulls: Vec<Duration> = expected.into_iter().map(|(_, full)| full).collect();
    assert_eq!(
        fulls,
        vec![
            Duration::from_millis(333),
            Duration::from_millis(666),
            Duration::from_millis(1332),
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(2),
        ],
        "the backoff doubles and stops at two seconds"
    );
    assert!(!script.succeeded.is_set());

    script.success_gate.set();
    startup
        .await
        .expect("the witness establishes the initial state");
    assert!(script.succeeded.is_set());
}

/// The header stream ends the startup when its first header arrives while a
/// local challenge is still waiting, and the witness is dropped with the
/// race.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_idle_home")]
async fn a_stream_header_ends_the_startup_race_while_the_witness_waits() {
    let script = ScriptedStartup::new(11, 1, true);
    let mut startup = Box::pin(initial_state_with(&script, true, Duration::from_secs(5)));
    assert!(futures::poll!(startup.as_mut()).is_pending());
    assert_eq!(
        script.challenges(),
        2,
        "one refusal, then the waiting challenge"
    );
    assert_eq!(script.pauses().len(), 1);

    script.stream_gate.set();
    startup.await.expect("the stream's header");
    assert!(
        !script.succeeded.is_set(),
        "the witness waiting on its second challenge was dropped with the race"
    );
}

/// Without a followed home schedule the startup waits on the stream alone:
/// the witness is never asked, and the stream's timeout is the startup error.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_idle_home")]
async fn a_non_followed_startup_waits_for_the_stream_alone() {
    let script = ScriptedStartup::new(13, 1, false);
    script.stream_gate.set();
    let error = initial_state_with(&script, false, Duration::from_secs(5))
        .await
        .expect_err("the stream timed out");
    assert!(
        error
            .to_string()
            .contains("initial verified state: timeout waiting for height 1"),
        "{error}"
    );
    assert_eq!(script.challenges(), 0);
    assert!(script.pauses().is_empty());
}
