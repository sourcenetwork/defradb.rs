//! The input limit each embedding endpoint's model reports, probed once per
//! endpoint and kept in a byte-bounded cache, oldest entry out first. An
//! endpoint that reports no limit is kept too, so it is not asked again on
//! every batch; a restart, or eviction, asks again.

use std::future::Future;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};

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
        P: Future<Output = Option<u32>>,
    {
        if let Some(limit) = self.reported.get(endpoint, 0) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return limit;
        }
        let probes = self.probes.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::debug!(probes, model = %endpoint.model, "probing an embedding model's input limit");
        let generation = self.reported.generation();
        let limit = probe.await;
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
                assert_eq!(
                    limits.reported(&endpoint("a"), async { Some(7) }).await,
                    Some(7)
                );
                assert_eq!(limits.reported(&endpoint("b"), async { None }).await, None);
            }
        })
        .unwrap();
        assert_eq!(limits.counts(), (2, 4));
    }

    #[test]
    fn a_full_table_drops_its_oldest_endpoint_first() {
        let probe = ModelLimits::new();
        workers::block_on(probe.reported(&endpoint("m0"), async { Some(1) })).unwrap();
        let one = probe.reported.bytes();
        let budget = one * 2 + one / 2;
        let limits = ModelLimits::with_budget(budget);
        workers::block_on(async {
            for index in 0..3 {
                let model = format!("m{index}");
                limits.reported(&endpoint(&model), async { Some(1) }).await;
                assert!(limits.reported.bytes() <= budget);
            }
            assert_eq!(limits.reported.len(), 2);
            limits.reported(&endpoint("m2"), async { Some(1) }).await;
            limits.reported(&endpoint("m1"), async { Some(1) }).await;
            assert_eq!(limits.counts(), (3, 2));
            limits.reported(&endpoint("m0"), async { Some(1) }).await;
            assert_eq!(limits.counts(), (4, 2));
        })
        .unwrap();
    }
}
