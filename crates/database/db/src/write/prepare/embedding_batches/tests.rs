use std::sync::Arc;
use std::time::Duration;

use query::prepared::{PreparedInputKind, PreparedInputMemo, PreparedInputRequest};
use serde_json::json;

use super::resolve_with;

/// How long one round trip takes on the test clock.
const LATENCY: Duration = Duration::from_millis(600);
/// One window's four batches answer in one `LATENCY`; the wave's nine batches
/// need three, past this deadline.
const DEADLINE: Duration = Duration::from_millis(1500);
/// Nine batches of at most 256 texts: three windows of four.
const TEXTS: usize = 2049;

/// A model that answers in the caller's own task, every text after
/// `LATENCY` on the edge's clock, so a paused clock makes the wave cost no
/// wall time and no run races the machine.
struct SlowProvider(edge::Edge);

impl inputs::Source for SlowProvider {
    type Key = crate::remote_inputs::Embedding;
    type Group = ();
    type Value = Arc<[f64]>;
    type Error = inputs::embeddings::EmbeddingCallError;

    fn name(&self) -> &'static str {
        "slow"
    }

    fn group(&self, _key: &Self::Key) {}

    fn fetch<'a>(
        &'a self,
        _group: &'a (),
        keys: &'a [Self::Key],
    ) -> defra_core::thread_bounds::MaybeBoxFuture<'a, inputs::Answers<Self::Value, Self::Error>>
    {
        Box::pin(async move {
            inputs::Network::sleep(&self.0, LATENCY).await;
            Ok((0..keys.len())
                .map(|_| Ok(Arc::from([1.0].as_slice())))
                .collect())
        })
    }

    fn retryable(&self, _error: &Self::Error) -> bool {
        false
    }

    fn cache_bytes(&self, _key: &Self::Key, _value: &Self::Value) -> Option<usize> {
        None
    }
}

#[test]
fn every_window_of_a_wave_gets_its_own_deadline() {
    edge::testing::paused(|edge| async move {
        let service = inputs::Service::new(
            SlowProvider(edge.clone()),
            inputs::Config {
                deadline: DEADLINE,
                max_batch: crate::remote_inputs::EMBEDDING_BATCH_SIZE,
                flights_per_group: crate::remote_inputs::EMBEDDING_FLIGHTS,
                ..inputs::Config::default()
            },
            inputs::Runtime::edge(edge),
        );
        let requests = embedding_requests(TEXTS, "windows");
        let request_refs: Vec<_> = requests.iter().collect();
        let started = inputs::Stopwatch::start();
        let answers = resolve_with(&service, None, &request_refs).await.unwrap();
        assert_eq!(answers.len(), TEXTS);
        let elapsed = Duration::from_micros(started.elapsed_micros());
        assert!(
            elapsed >= DEADLINE,
            "the wave outlasted one deadline and still got every vector: {elapsed:?}"
        );
    });
}

/// An embedding source answered in the caller's own task, so no socket is
/// opened: every key gets a vector unless it is the one `refuses`, whatever
/// order the service asks them in and however it batches them.
struct Scripted {
    refuses: Option<crate::remote_inputs::Embedding>,
    asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Scripted {
    fn new(
        refuses: Option<crate::remote_inputs::Embedding>,
    ) -> (
        inputs::Service<Self>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let source = Self {
            refuses,
            asked: std::sync::Arc::clone(&asked),
        };
        let service = inputs::Service::new(
            source,
            inputs::Config {
                max_batch: 4,
                flights_per_group: 4,
                ..inputs::Config::default()
            },
            inputs::Runtime::inline(),
        );
        (service, asked)
    }
}

impl inputs::Source for Scripted {
    type Key = crate::remote_inputs::Embedding;
    type Group = ();
    type Value = std::sync::Arc<[f64]>;
    type Error = inputs::embeddings::EmbeddingCallError;

    fn name(&self) -> &'static str {
        "scripted"
    }

    fn group(&self, _key: &Self::Key) {}

    fn fetch<'a>(
        &'a self,
        _group: &'a (),
        keys: &'a [Self::Key],
    ) -> defra_core::thread_bounds::MaybeBoxFuture<'a, inputs::Answers<Self::Value, Self::Error>>
    {
        Box::pin(async move {
            self.asked
                .fetch_add(keys.len(), std::sync::atomic::Ordering::SeqCst);
            Ok(keys
                .iter()
                .map(|key| {
                    if self.refuses.as_ref() == Some(key) {
                        Err(inputs::embeddings::EmbeddingCallError::final_error(
                            "the model said no",
                        ))
                    } else {
                        Ok(std::sync::Arc::from([0.5].as_slice()))
                    }
                })
                .collect())
        })
    }

    fn retryable(&self, _error: &Self::Error) -> bool {
        false
    }

    fn cache_bytes(&self, _key: &Self::Key, _value: &Self::Value) -> Option<usize> {
        None
    }
}

/// The key the source is asked for `request` under.
fn key_of(request: &PreparedInputRequest) -> crate::remote_inputs::Embedding {
    crate::remote_inputs::Embedding::new(
        crate::search::embedding::EmbeddingInput::decode(request.exact_request()).unwrap(),
    )
}

fn embedding_requests(count: usize, model: &str) -> Vec<PreparedInputRequest> {
    (0..count)
        .map(|index| {
            PreparedInputRequest::new(
                PreparedInputKind::Embedding,
                serde_json::to_vec(&json!({
                    "provider": "openai", "url": "http://scripted.invalid", "model": model,
                    "api_key": "", "text": format!("text {index}"),
                }))
                .unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_window_asks_the_model_only_for_the_texts_its_memo_does_not_hold() {
    let (service, asked) = Scripted::new(None);
    let requests = embedding_requests(5, "partial");
    let request_refs: Vec<_> = requests.iter().collect();
    let memo = PreparedInputMemo::default();
    let held: Vec<_> = requests
        .iter()
        .take(2)
        .map(|request| memo.insert(request.clone(), Arc::<[u8]>::from(&b"[0.5]"[..])))
        .collect();
    let answers = workers::block_on(resolve_with(&service, Some(&memo), &request_refs))
        .unwrap()
        .unwrap();
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(answers[..2], held[..]);
    assert_eq!(answers.len(), 5);
    assert_eq!(memo.len(), 5);
}

#[test]
fn a_wave_whose_memo_holds_every_text_asks_the_model_nothing() {
    let (service, asked) = Scripted::new(None);
    let requests = embedding_requests(5, "all-held");
    let request_refs: Vec<_> = requests.iter().collect();
    let memo = PreparedInputMemo::default();
    let held: Vec<_> = requests
        .iter()
        .map(|request| memo.insert(request.clone(), Arc::<[u8]>::from(&b"[0.5]"[..])))
        .collect();
    let answers = workers::block_on(resolve_with(&service, Some(&memo), &request_refs))
        .unwrap()
        .unwrap();
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(answers, held);
}

#[test]
fn a_text_the_model_refuses_leaves_the_answers_that_arrived_before_it() {
    let requests = embedding_requests(5, "refused");
    let request_refs: Vec<_> = requests.iter().collect();
    let (service, _) = Scripted::new(Some(key_of(&requests[3])));
    let memo = PreparedInputMemo::default();
    let error = workers::block_on(resolve_with(&service, Some(&memo), &request_refs))
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("embedding error"), "{error}");
    assert!(memo.get(&requests[0]).is_some());
    assert!(memo.get(&requests[2]).is_some());
    assert!(memo.get(&requests[4]).is_some());
    assert!(memo.get(&requests[3]).is_none());
}

#[test]
fn the_wave_after_a_failure_asks_only_for_the_texts_still_missing() {
    let requests = embedding_requests(5, "retried");
    let request_refs: Vec<_> = requests.iter().collect();
    let memo = PreparedInputMemo::default();
    let (refusing, _) = Scripted::new(Some(key_of(&requests[3])));
    let failed = workers::block_on(resolve_with(&refusing, Some(&memo), &request_refs))
        .unwrap()
        .unwrap_err();
    assert!(failed.to_string().contains("embedding error"), "{failed}");

    let (answering, asked) = Scripted::new(None);
    let answers = workers::block_on(resolve_with(&answering, Some(&memo), &request_refs))
        .unwrap()
        .unwrap();
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(answers.len(), 5);
    assert_eq!(memo.len(), 5);
}
