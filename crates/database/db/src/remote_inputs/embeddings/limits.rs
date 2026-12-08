//! The input limit each embedding endpoint's model reports, probed once per
//! endpoint and kept in a byte-bounded cache, oldest entry out first. An
//! endpoint that answered with no limit is kept too, so it is not asked again
//! on every batch. A probe that could not reach the provider is not kept, so
//! the next batch asks again; it never replaces an answer already kept.

use std::future::Future;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};

use inputs::embeddings::ReportedLimit;

use super::Endpoint;

/// Room for a few hundred endpoints.
const BUDGET: usize = 64 << 10;

pub(super) struct ModelLimits {
    reported: inputs::Cache<Endpoint, Option<u32>>,
    probes: AtomicU64,
    hits: AtomicU64,
}

impl ModelLimits {
    pub(super) fn new() -> Self {
        Self::with_budget(BUDGET)
    }

    fn with_budget(budget: usize) -> Self {
        Self {
            reported: inputs::Cache::new(budget, None),
            probes: AtomicU64::new(0),
            hits: AtomicU64::new(0),
        }
    }

    /// The limit `endpoint` reported, from the cache, else from `probe`.
    pub(super) async fn reported<P>(&self, endpoint: &Endpoint, probe: P) -> Option<u32>
    where
        P: Future<Output = ReportedLimit>,
    {
        if let Some(limit) = self.reported.get(endpoint, 0) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return limit;
        }
        let probes = self.probes.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::debug!(probes, model = %endpoint.model, "probing an embedding model's input limit");
        let generation = self.reported.generation();
        let limit = match probe.await {
            ReportedLimit::Limit(limit) => Some(limit),
            ReportedLimit::None => None,
            ReportedLimit::Unreachable => return None,
        };
        let bytes = size_of::<Endpoint>()
            + endpoint.provider.len()
            + endpoint.url.len()
            + endpoint.model.len()
            + endpoint.api_key.len();
        self.reported
            .insert(endpoint.clone(), limit, bytes, 0, generation);
        limit
    }

    /// Probes sent and answers found cached, since the service started.
    #[cfg(test)]
    fn counts(&self) -> (u64, u64) {
        (
            self.probes.load(Ordering::Relaxed),
            self.hits.load(Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn endpoint(model: &str) -> Endpoint {
        Endpoint {
            provider: Arc::from("ollama"),
            url: Arc::from("http://localhost:11434/api"),
            model: Arc::from(model),
            api_key: Arc::from(""),
            max_tokens: None,
        }
    }

    #[test]
    fn an_endpoint_is_probed_once_whatever_it_answers() {
        let limits = ModelLimits::new();
        workers::block_on(async {
            for _ in 0..3 {
                let seven = async { ReportedLimit::Limit(7) };
                assert_eq!(limits.reported(&endpoint("a"), seven).await, Some(7));
                let none = async { ReportedLimit::None };
                assert_eq!(limits.reported(&endpoint("b"), none).await, None);
            }
        })
        .unwrap();
        assert_eq!(limits.counts(), (2, 4));
    }

    #[test]
    fn an_unreachable_provider_is_asked_again() {
        let limits = ModelLimits::new();
        workers::block_on(async {
            let down = async { ReportedLimit::Unreachable };
            assert_eq!(limits.reported(&endpoint("a"), down).await, None);
            let back = async { ReportedLimit::Limit(8) };
            assert_eq!(limits.reported(&endpoint("a"), back).await, Some(8));
            // A later failure does not replace the answer kept.
            let down = async { ReportedLimit::Unreachable };
            assert_eq!(limits.reported(&endpoint("a"), down).await, Some(8));
        })
        .unwrap();
        assert_eq!(limits.counts(), (2, 1));
    }

    #[test]
    fn a_full_table_drops_its_oldest_endpoint_first() {
        let probe = ModelLimits::new();
        workers::block_on(probe.reported(&endpoint("m0"), async { ReportedLimit::Limit(1) }))
            .unwrap();
        let one = probe.reported.bytes();
        let budget = one * 2 + one / 2;
        let limits = ModelLimits::with_budget(budget);
        workers::block_on(async {
            for index in 0..3 {
                let model = format!("m{index}");
                limits
                    .reported(&endpoint(&model), async { ReportedLimit::Limit(1) })
                    .await;
                assert!(limits.reported.bytes() <= budget);
            }
            assert_eq!(limits.reported.len(), 2);
            limits
                .reported(&endpoint("m2"), async { ReportedLimit::Limit(1) })
                .await;
            limits
                .reported(&endpoint("m1"), async { ReportedLimit::Limit(1) })
                .await;
            assert_eq!(limits.counts(), (3, 2));
            limits
                .reported(&endpoint("m0"), async { ReportedLimit::Limit(1) })
                .await;
            assert_eq!(limits.counts(), (4, 2));
        })
        .unwrap();
    }
}
