//! The raw topics a node joins at start: the KMS's and the default ones.
//!
//! A join fails when no hub confirms it, and a hub that is down must not keep
//! the node from starting. So the start tries each topic once, and a topic
//! that failed is tried again in the background until it is joined or the
//! coordinator shuts down. Modeled in `proofs/tla/StartTopicJoin.tla`.

use blockstore::Blockstore;

use super::reconcile::{RECONCILE_RETRY_MAX, RECONCILE_RETRY_MIN};
use super::SyncCoordinator;
use crate::transport::P2PTransport;

impl<B, T> SyncCoordinator<B, T>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    /// Joins `topics` as raw topics, all at once, and returns once each was
    /// tried. Those that failed converge in the background.
    pub async fn join_start_topics(&self, topics: Vec<String>) {
        let tries = topics.into_iter().map(|topic| async move {
            let joined = self.transport().subscribe_raw(topic.clone()).await;
            (topic, joined)
        });
        for (topic, joined) in futures::future::join_all(tries).await {
            if let Err(error) = joined {
                tracing::warn!(topic, %error, "failed to join a start topic; retrying in the background");
                self.retry_start_topic(topic);
            }
        }
    }

    fn retry_start_topic(&self, topic: String) {
        let transport = self.transport().clone();
        let shutdown = self.shutdown_handle();
        self.spawn_background_task("start_topic_join", async move {
            use futures_lite::FutureExt;
            let retries = async {
                let mut delay = RECONCILE_RETRY_MIN;
                loop {
                    crate::rt::time::sleep(delay).await;
                    let Err(error) = transport.subscribe_raw(topic.clone()).await else {
                        return;
                    };
                    tracing::warn!(topic, %error, "failed to join a start topic; retrying in the background");
                    delay = (delay * 2).min(RECONCILE_RETRY_MAX);
                }
            };
            shutdown.cancelled().or(retries).await;
        });
    }
}
