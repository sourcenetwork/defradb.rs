//! The network edge's half of compiled-query sharing: publishes the query shapes this node
//! compiled on the sharing topic and hands the shapes peers publish to the node's inbox.
//!
//! Invariants: every publish and every receive is one message, never retried here; a failed
//! publish is counted and logged at debug; the task holds no state beyond its two ends and ends
//! with its subscription, its outbox, or the edge.

use db::compiled_queries::SharingEnds;
use futures::future::{select, Either};
use query::sagax_bridge::sharing::TOPIC;

use crate::{ApplicationTopics, TopicPublishers};

/// Serves `ends` on the sharing topic of `topics` as a service on `edge`; stopping or dropping
/// the service ends it.
pub fn spawn_compiled_query_sharing(
    topics: ApplicationTopics,
    ends: SharingEnds,
    edge: &edge::Edge,
) -> edge::Service {
    edge.spawn_service(serve(topics, ends))
}

async fn serve(topics: ApplicationTopics, ends: SharingEnds) {
    let mut subscription = match topics
        .subscribe(TOPIC, TopicPublishers::AnyAdmittedPeer)
        .await
    {
        Ok(subscription) => subscription,
        Err(error) => {
            tracing::warn!(%error, "compiled query sharing could not start");
            return;
        }
    };
    loop {
        let next = {
            let outbound = std::pin::pin!(ends.outbox.recv_async());
            let inbound = std::pin::pin!(subscription.recv());
            match select(outbound, inbound).await {
                Either::Left((message, _)) => message.map(Next::Publish),
                Either::Right((message, _)) => message.map(|m| Next::Offer(m.payload)),
            }
        };
        match next {
            Some(Next::Publish(message)) => match topics.publish(TOPIC, message).await {
                Ok(_) => ends.published(),
                Err(error) => {
                    tracing::debug!(%error, "compiled query shape not published");
                    ends.publish_failed();
                }
            },
            Some(Next::Offer(message)) => {
                ends.inbox.offer(&message);
            }
            None => return,
        }
    }
}

enum Next {
    Publish(Vec<u8>),
    Offer(Vec<u8>),
}
