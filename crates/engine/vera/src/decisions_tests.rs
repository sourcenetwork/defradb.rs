//! The decision service against a counting provider with injected latency:
//! concurrent checks of one tuple make one call, a page's checks run at
//! once, and only a decision keyed by a verified state is cached.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use kovan::Atom;

use super::*;
use crate::provider::{ProviderError, ProviderPolicyInfo, SubjectRef};

const LATENCY: Duration = Duration::from_millis(100);

/// Answers every check with an allow after `LATENCY`, counting the calls; its
/// verified state is whatever the test sets.
struct CountingProvider {
    calls: AtomicUsize,
    state: Atom<Option<String>>,
}

impl CountingProvider {
    fn new(state: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            state: Atom::new(state.map(str::to_string)),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl VeraProvider for CountingProvider {
    fn authorized_account(&self) -> String {
        String::new()
    }
    async fn create_bearer_token(&self, _: &str) -> crate::Result<String> {
        unreachable!("decisions only")
    }
    fn self_did(&self) -> Option<String> {
        None
    }
    async fn create_policy(&self, _: &str, _: Option<acp::PolicyNonce>) -> crate::Result<String> {
        unreachable!("decisions only")
    }
    async fn register_object(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> crate::Result<()> {
        unreachable!("decisions only")
    }
    async fn archive_object(&self, _: &str, _: &str, _: &str, _: &str) -> crate::Result<()> {
        unreachable!("decisions only")
    }
    async fn set_relationship(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &SubjectRef,
    ) -> crate::Result<bool> {
        unreachable!("decisions only")
    }
    async fn delete_relationship(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &SubjectRef,
    ) -> crate::Result<bool> {
        unreachable!("decisions only")
    }
    async fn query_policy(&self, _: &str) -> crate::Result<Option<ProviderPolicyInfo>> {
        unreachable!("decisions only")
    }
    async fn query_object_owner(&self, _: &str, _: &str, _: &str) -> crate::Result<(bool, String)> {
        unreachable!("decisions only")
    }
    async fn verify_access(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> crate::Result<bool> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        nuclei::time::sleep(LATENCY).await;
        Ok(true)
    }
    async fn verify_access_for_cache(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        permission: &str,
        actor_did: &str,
        state: Option<&str>,
    ) -> crate::Result<(bool, bool)> {
        let allowed = self
            .verify_access(policy_id, resource, object_id, permission, actor_did)
            .await?;
        Ok((
            allowed,
            state.is_some() && state == self.decision_state().as_deref(),
        ))
    }

    fn decision_state(&self) -> Option<String> {
        self.state.load_clone()
    }
}

/// Round trips as tasks of the test's nuclei runtime, whose time it pauses.
struct TestNetwork;

impl inputs::Network for TestNetwork {
    fn spawn(&self, work: defra_core::thread_bounds::MaybeBoxFuture<'static, ()>) {
        nuclei::spawn(work).detach();
    }

    fn sleep(&self, duration: Duration) -> defra_core::thread_bounds::MaybeBoxFuture<'static, ()> {
        Box::pin(nuclei::time::sleep(duration))
    }
}

fn test_network() -> inputs::Runtime {
    inputs::Runtime::new(Arc::new(TestNetwork), Arc::new(inputs::RuntimeClock::new()))
}

fn service(provider: &Arc<CountingProvider>) -> inputs::Service<RemoteDecisions> {
    inputs::Service::new(
        RemoteDecisions {
            provider: Arc::clone(provider) as Arc<dyn VeraProvider>,
        },
        config(Duration::from_secs(5)),
        test_network(),
    )
}

fn key(object: &str, state: Option<String>) -> DecisionKey {
    DecisionKey {
        actor: "did:key:reader".into(),
        policy: "policy".into(),
        resource: "files".into(),
        object: object.into(),
        permission: "read".into(),
        state,
    }
}

/// A provider that answers `query_policy` but does not opt in with
/// `query_policy_current` withholds a current read: an answer from a record
/// verified at an earlier revision cannot pass for the deployment now.
#[nuclei::test]
async fn a_provider_that_does_not_opt_in_offers_no_current_policy_read() {
    let provider = CountingProvider::new(None);
    assert!(
        matches!(
            provider.query_policy_current("policy").await,
            Err(ProviderError::Unsupported(_))
        ),
        "the default withholds the current read"
    );
}

#[nuclei::test(start_paused = true)]
async fn concurrent_checks_of_one_tuple_make_one_call() {
    let provider = CountingProvider::new(None);
    let decisions = service(&provider);
    let answers = decisions
        .get_many((0..8).map(|_| key("doc", None)).collect())
        .await;
    assert!(answers
        .into_iter()
        .all(|answer| matches!(answer, Ok((true, _)))));
    assert_eq!(provider.calls(), 1);
}

#[nuclei::test(start_paused = true)]
async fn a_page_of_checks_runs_at_once() {
    let provider = CountingProvider::new(None);
    let decisions = service(&provider);
    let started = nuclei::time::Instant::now();
    let answers = decisions
        .get_many(
            (0..16)
                .map(|index| key(&format!("doc-{index}"), None))
                .collect(),
        )
        .await;
    assert!(answers
        .into_iter()
        .all(|answer| matches!(answer, Ok((true, _)))));
    assert_eq!(provider.calls(), 16);
    assert_eq!(
        started.elapsed(),
        LATENCY,
        "one round trip of time, not sixteen"
    );
}

#[nuclei::test(start_paused = true)]
async fn only_a_decision_at_a_verified_state_is_cached_and_a_new_state_asks_again() {
    let provider = CountingProvider::new(None);
    let decisions = service(&provider);
    decisions.get(key("doc", None)).await.unwrap();
    decisions.get(key("doc", None)).await.unwrap();
    assert_eq!(
        provider.calls(),
        2,
        "without a verified state nothing is cached"
    );

    let root = Some("0x01".to_string());
    provider.state.store(root.clone());
    decisions.get(key("doc", root.clone())).await.unwrap();
    decisions.get(key("doc", root)).await.unwrap();
    assert_eq!(provider.calls(), 3, "the same state answers from the cache");

    decisions
        .get(key("doc", Some("0x02".into())))
        .await
        .unwrap();
    assert_eq!(provider.calls(), 4, "a new state is a new key");
}

#[nuclei::test(start_paused = true)]
#[mantra_macros::req_test("defra.acp.foreign_policy")]
async fn a_decision_at_another_state_is_not_kept_under_the_requested_key() {
    let provider = CountingProvider::new(Some("new"));
    let decisions = service(&provider);
    let old = key("doc", Some("old".into()));
    assert_eq!(decisions.get(old.clone()).await.unwrap(), (true, false));
    assert_eq!(decisions.get(old).await.unwrap(), (true, false));
    assert_eq!(provider.calls(), 2);
}
