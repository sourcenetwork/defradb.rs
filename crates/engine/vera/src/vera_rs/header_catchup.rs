//! Catch up a new subscription to a block finalized before it opened.
//! The light client authenticates the fetched header as it does streamed ones.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use acp_light_client::{AcpTransport, FreshnessPolicy, HeaderStream, TransportError};
use commonware_codec::Decode as _;
use futures::future::BoxFuture;
use futures::{FutureExt as _, StreamExt as _};
use serde_json::{json, Value};
use tracing::debug;
use vera_domain::{Block, BlockCfg, GossipHeader, LightBlock, TxCfg, MAX_BLOCK_TXS, MAX_TX_BYTES};

const NODE_STATUS: &str = "vera_nodeStatus";
const LIGHT_BLOCK: &str = "vera_getLightBlock";

/// The most bytes of a node status answer read.
const STATUS_BYTES: usize = 64 << 10;

/// The most bytes of a light block answer read: the limit acp-light-client
/// reads one with (`LIGHT_BLOCK_RESPONSE_BYTES`).
const LIGHT_BLOCK_BYTES: usize = 4 << 20;

pub(super) struct NetworkHeaders {
    pub(super) inner: std::sync::Arc<dyn AcpTransport>,
    pub(super) timeout: Duration,
    pub(super) edge: edge::Edge,
}

impl AcpTransport for NetworkHeaders {
    fn call(
        &self,
        method: &'static str,
        params: Value,
        max_bytes: usize,
    ) -> BoxFuture<'_, Result<Value, TransportError>> {
        self.inner.call(method, params, max_bytes)
    }

    fn subscribe_headers(&self) -> BoxFuture<'_, Result<HeaderStream, TransportError>> {
        async move {
            let queued = self.inner.subscribe_headers().await?;
            let head = match self
                .edge
                .timeout(self.timeout, finalized(self.inner.as_ref()))
                .await
            {
                Ok(head) => head,
                Err(edge::EdgeError::Deadline(_)) => {
                    debug!(
                        timeout = ?self.timeout,
                        "Vera finalized-head catch-up timed out; keeping the queued stream"
                    );
                    None
                }
                Err(edge::EdgeError::Closed) => {
                    debug!("Vera finalized-head catch-up stopped with the runtime");
                    None
                }
                Err(error) => {
                    debug!(%error, "Vera finalized-head catch-up failed");
                    None
                }
            };
            Ok(prepend_head(head, queued))
        }
        .boxed()
    }
}

/// Reads the newest finalized header after the subscription has been accepted.
pub async fn finalized(transport: &dyn AcpTransport) -> Option<GossipHeader> {
    let status = match transport.call(NODE_STATUS, json!([]), STATUS_BYTES).await {
        Ok(status) => status,
        Err(error) => {
            debug!(%error, "Vera finalized-head status lookup failed");
            return None;
        }
    };
    let height = status.get("finalizedHeight").and_then(Value::as_u64)?;
    let chain_id = status.get("chainId").and_then(Value::as_u64)?;
    if height == 0 {
        return None;
    }
    let light = match transport
        .call(LIGHT_BLOCK, json!([height]), LIGHT_BLOCK_BYTES)
        .await
    {
        Ok(light) => light,
        Err(error) => {
            debug!(%error, height, "Vera finalized-head block lookup failed");
            return None;
        }
    };
    let light: LightBlock = serde_json::from_value(light).ok()?;
    let header = header(&light, chain_id)?;
    (header.height == height && recent(header.timestamp, SystemTime::now())).then_some(header)
}

/// Try the fetched head first and retain every queued notification. A fetched
/// head can fail authentication, and a queued header can belong to a later term.
pub fn prepend_head(head: Option<GossipHeader>, queued: HeaderStream) -> HeaderStream {
    match head {
        Some(head) => futures::stream::once(async move { Ok(head) })
            .chain(queued)
            .boxed(),
        None => queued,
    }
}

/// The header of the block `light` carries, as the node would stream it.
fn header(light: &LightBlock, chain_id: u64) -> Option<GossipHeader> {
    let encoded = hex::decode(light.block.strip_prefix("0x").unwrap_or(&light.block)).ok()?;
    let block = Block::decode_cfg(
        commonware_codec::Copying(encoded.as_slice()),
        &BlockCfg {
            max_txs: MAX_BLOCK_TXS,
            tx: TxCfg {
                max_tx_bytes: MAX_TX_BYTES,
            },
        },
    )
    .ok()?;
    let hash = light.block_hash.parse().ok()?;
    (block.height == light.height)
        .then(|| GossipHeader::from_block_with_hash(&block, hash, chain_id, 0))
}

/// Whether the block time is inside the light client's default age limit.
fn recent(timestamp: u64, now: SystemTime) -> bool {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    now.saturating_sub(Duration::from_secs(timestamp)) < FreshnessPolicy::default().max_age
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use futures::future::BoxFuture;

    use super::*;

    #[derive(Default)]
    struct OrderedHeadless {
        next: AtomicUsize,
        subscribed_at: AtomicUsize,
        called_at: AtomicUsize,
    }

    impl AcpTransport for OrderedHeadless {
        fn call(
            &self,
            _method: &'static str,
            _params: Value,
            _max_bytes: usize,
        ) -> BoxFuture<'_, Result<Value, TransportError>> {
            self.called_at.store(
                self.next.fetch_add(1, Ordering::SeqCst) + 1,
                Ordering::SeqCst,
            );
            async { Err(TransportError::other("head lookup failed")) }.boxed()
        }

        fn subscribe_headers(&self) -> BoxFuture<'_, Result<HeaderStream, TransportError>> {
            self.subscribed_at.store(
                self.next.fetch_add(1, Ordering::SeqCst) + 1,
                Ordering::SeqCst,
            );
            async { Ok(futures::stream::empty().boxed()) }.boxed()
        }
    }

    #[test]
    fn a_head_older_than_the_light_clients_freshness_limit_is_not_sent() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        assert!(recent(1_000, now));
        let bound = FreshnessPolicy::default().max_age.as_secs();
        assert!(recent(1_000 - bound + 1, now));
        assert!(!recent(1_000 - bound, now));
        // A block stamped ahead of this clock is the light client's to judge.
        assert!(recent(1_010, now));
    }

    #[nuclei::test]
    async fn a_failed_head_lookup_keeps_the_subscription_opened_first() {
        let inner = Arc::new(OrderedHeadless::default());
        let headers = NetworkHeaders {
            inner: inner.clone(),
            timeout: Duration::from_secs(1),
            edge: edge::testing::edge(),
        };

        let stream = headers.subscribe_headers().await.expect("subscription");
        assert_eq!(inner.subscribed_at.load(Ordering::SeqCst), 1);
        assert_eq!(inner.called_at.load(Ordering::SeqCst), 2);
        assert!(stream.collect::<Vec<_>>().await.is_empty());
    }
}
