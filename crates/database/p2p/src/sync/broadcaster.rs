//! Broadcasting functionality for P2P sync.
//!
//! This module handles broadcasting block updates to the network over topics.
//! Updates are published to both document-specific and collection-specific topics.
//!
//! # Go Compatibility
//!
//! This matches Go's `SendUpdate()` in `p2p.go:532-563` which publishes to both
//! DocID and CollectionID topics.

use bytes::Bytes;
use cid::Cid;

use crate::error::{Error, Result};
use crate::message::PushLogBroadcast;
use crate::topics::DefraTopic;
use crate::transport::{DynTransport, MessageId, P2PTransport};

/// Result of a broadcast operation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BroadcastResult {
    /// The collection is local-only, so no network announcement was attempted.
    LocalOnly,
    /// Every attempted topic received the message (both topics in dual-topic
    /// mode, or the collection topic in collection-only mode).
    Success,
    /// Only the document topic received the message.
    PartialDocumentOnly {
        /// Error from the collection topic publish.
        collection_error: String,
        /// Whether that error is gossipsub's "no peer subscribed to this
        /// topic" (`Error::is_no_topic_peer`), which Go publishes to no one
        /// without an error, rather than a publish that failed.
        collection_error_is_no_topic_peer: bool,
    },
    /// Only the collection topic received the message.
    PartialCollectionOnly {
        /// Error from the document topic publish.
        document_error: String,
        /// Whether that error is gossipsub's "no peer subscribed to this
        /// topic" (`Error::is_no_topic_peer`), which Go publishes to no one
        /// without an error, rather than a publish that failed.
        document_error_is_no_topic_peer: bool,
    },
    /// No connected peer, or no peer subscribed to any attempted topic, so
    /// nothing was sent. Go publishes such an update to no one, without error.
    NoSubscribers,
}

/// Broadcaster for sending block updates to the P2P network.
#[derive(Clone)]
pub struct Broadcaster {
    transport: DynTransport,
}

impl Broadcaster {
    /// Create a new broadcaster.
    pub fn new<T>(transport: T) -> Self
    where
        T: P2PTransport,
    {
        Self {
            transport: DynTransport::from_transport(transport),
        }
    }

    /// Subscribe to a collection topic.
    pub async fn subscribe_collection(&self, collection_id: &str) -> Result<bool> {
        let topic = DefraTopic::collection(collection_id);
        self.transport.subscribe(topic).await
    }

    /// Subscribe to a specific document topic.
    pub async fn subscribe_document(&self, doc_id: &str) -> Result<bool> {
        let topic = DefraTopic::document(doc_id);
        self.transport.subscribe(topic).await
    }

    /// Unsubscribe from a collection topic.
    pub async fn unsubscribe_collection(&self, collection_id: &str) -> Result<bool> {
        let topic = DefraTopic::collection(collection_id);
        self.transport.unsubscribe(topic).await
    }

    /// Unsubscribe from a document topic.
    pub async fn unsubscribe_document(&self, doc_id: &str) -> Result<bool> {
        let topic = DefraTopic::document(doc_id);
        self.transport.unsubscribe(topic).await
    }

    /// Broadcast an update to the network.
    ///
    /// This publishes to both the document-specific and collection-specific topics,
    /// matching Go's `SendUpdate()` behavior.
    pub async fn broadcast_update(&self, broadcast: &PushLogBroadcast) -> Result<BroadcastResult> {
        self.broadcast_update_with_policy(broadcast, true).await
    }

    /// Broadcast an update to the network, optionally skipping the per-document
    /// topic so the transport tracks only collection topics.
    pub async fn broadcast_update_with_policy(
        &self,
        broadcast: &PushLogBroadcast,
        publish_document_topic: bool,
    ) -> Result<BroadcastResult> {
        let collection_topic = DefraTopic::collection(&broadcast.collection_id);
        if !publish_document_topic || broadcast.doc_id.is_empty() {
            let collection_result = self
                .transport
                .publish(collection_topic, broadcast.clone())
                .await;
            return classify_collection_only_publish(broadcast, &collection_result);
        }

        let doc_topic = DefraTopic::document(&broadcast.doc_id);
        let doc_result = self.transport.publish(doc_topic, broadcast.clone()).await;
        let collection_result = self
            .transport
            .publish(collection_topic, broadcast.clone())
            .await;

        classify_publishes(broadcast, &doc_result, &collection_result)
    }

    /// Create a PushLogBroadcast from block data.
    pub fn create_broadcast(
        cid: &Cid,
        block: &[u8],
        doc_id: &str,
        collection_id: &str,
        creator: &str,
    ) -> PushLogBroadcast {
        PushLogBroadcast::new(
            doc_id.to_string(),
            Bytes::from(cid.to_bytes()),
            collection_id.to_string(),
            creator.to_string(),
            Bytes::copy_from_slice(block),
        )
    }

    /// Get the underlying transport reference.
    pub fn transport(&self) -> &DynTransport {
        &self.transport
    }
}

/// Classify a collection-only broadcast publish.
fn classify_collection_only_publish(
    broadcast: &PushLogBroadcast,
    collection_result: &Result<MessageId>,
) -> Result<BroadcastResult> {
    match collection_result {
        Ok(col_msg_id) => {
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                ?col_msg_id,
                "Broadcast to collection topic"
            );
            Ok(BroadcastResult::Success)
        }
        Err(col_err) if col_err.is_no_topic_peer() => {
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                "No peer subscribed to the collection topic; nothing to announce"
            );
            Ok(BroadcastResult::NoSubscribers)
        }
        Err(Error::TopicsFull(msg)) => Err(Error::TopicsFull(msg.clone())),
        Err(col_err) => Err(Error::TopicPublish(format!(
            "failed to publish to collection topic: {col_err}"
        ))),
    }
}

/// What a broadcast did, from its two publishes: the document topic's and the
/// collection topic's, in that order. A topic no peer subscribed to is
/// gossipsub's `InsufficientPeers`, which Go publishes to no one without an
/// error; the result names that case in its `*_is_no_topic_peer` field, so a
/// caller decides without reading the error text.
fn classify_publishes(
    broadcast: &PushLogBroadcast,
    doc_result: &Result<MessageId>,
    collection_result: &Result<MessageId>,
) -> Result<BroadcastResult> {
    match (doc_result, collection_result) {
        (Ok(doc_msg_id), Ok(col_msg_id)) => {
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                ?doc_msg_id,
                ?col_msg_id,
                "Broadcast to both topics"
            );
            Ok(BroadcastResult::Success)
        }
        (Ok(_), Err(Error::TopicsFull(msg))) => {
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                error = %msg,
                "Partial broadcast failed: document topic succeeded, collection topic hit topics full"
            );
            Err(Error::TopicsFull(format!(
                "document topic succeeded, collection topic failed: {msg}"
            )))
        }
        (Ok(_), Err(e)) => {
            let no_topic_peer = e.is_no_topic_peer();
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                error = %e,
                no_topic_peer,
                "Partial broadcast: document topic succeeded, collection topic failed"
            );
            Ok(BroadcastResult::PartialDocumentOnly {
                collection_error: e.to_string(),
                collection_error_is_no_topic_peer: no_topic_peer,
            })
        }
        (Err(Error::TopicsFull(msg)), Ok(_)) => {
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                error = %msg,
                "Partial broadcast failed: collection topic succeeded, document topic hit topics full"
            );
            Err(Error::TopicsFull(format!(
                "collection topic succeeded, document topic failed: {msg}"
            )))
        }
        (Err(e), Ok(_)) => {
            let no_topic_peer = e.is_no_topic_peer();
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                error = %e,
                no_topic_peer,
                "Partial broadcast: collection topic succeeded, document topic failed"
            );
            Ok(BroadcastResult::PartialCollectionOnly {
                document_error: e.to_string(),
                document_error_is_no_topic_peer: no_topic_peer,
            })
        }
        (Err(doc_err), Err(col_err))
            if doc_err.is_no_topic_peer() && col_err.is_no_topic_peer() =>
        {
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                "No peer subscribed to the write's topics; nothing to announce"
            );
            Ok(BroadcastResult::NoSubscribers)
        }
        (Err(doc_err), Err(col_err)) => {
            tracing::debug!(
                doc_id = %broadcast.doc_id,
                collection_id = %broadcast.collection_id,
                doc_error = %doc_err,
                collection_error = %col_err,
                "Broadcast to both topics failed"
            );
            if doc_err.is_topics_full() || col_err.is_topics_full() {
                return Err(Error::TopicsFull(format!(
                    "doc={doc_err}, collection={col_err}"
                )));
            }
            Err(Error::TopicPublish(format!(
                "failed to publish to both topics: doc={}, collection={}",
                doc_err, col_err
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::MessageId;

    fn broadcast() -> PushLogBroadcast {
        PushLogBroadcast::new(
            "doc-1".to_string(),
            Bytes::from_static(&[0x01]),
            "collection-1".to_string(),
            "did:key:creator".to_string(),
            Bytes::from_static(b"block"),
        )
    }

    fn no_topic_peer() -> Result<MessageId> {
        Err(Error::TopicPublish("InsufficientPeers".to_string()))
    }

    fn published() -> Result<MessageId> {
        Ok(MessageId::new("message".to_string()))
    }

    /// The inverse of the collection-only case: no peer on the collection
    /// topic, so the write is announced on the document topic alone, and the
    /// result says the collection error was a topic with no peer rather than
    /// a publish that failed.
    #[test]
    fn a_collection_topic_with_no_peer_is_reported_as_a_no_topic_peer() {
        let result = classify_publishes(&broadcast(), &published(), &no_topic_peer()).unwrap();

        let BroadcastResult::PartialDocumentOnly {
            collection_error,
            collection_error_is_no_topic_peer,
        } = result
        else {
            panic!("expected a document-only broadcast, got {result:?}");
        };
        assert!(collection_error.contains("InsufficientPeers"));
        assert!(collection_error_is_no_topic_peer);
    }

    /// A collection topic whose publish really failed is not a no-topic-peer
    /// case: a caller must report it.
    #[test]
    fn a_failed_collection_publish_is_not_a_no_topic_peer() {
        let result = classify_publishes(
            &broadcast(),
            &published(),
            &Err(Error::TopicPublish("MessageTooLarge".to_string())),
        )
        .unwrap();

        let BroadcastResult::PartialDocumentOnly {
            collection_error_is_no_topic_peer,
            ..
        } = result
        else {
            panic!("expected a document-only broadcast, got {result:?}");
        };
        assert!(!collection_error_is_no_topic_peer);
    }

    #[test]
    fn a_document_topic_with_no_peer_is_reported_as_a_no_topic_peer() {
        let result = classify_publishes(&broadcast(), &no_topic_peer(), &published()).unwrap();

        let BroadcastResult::PartialCollectionOnly {
            document_error_is_no_topic_peer,
            ..
        } = result
        else {
            panic!("expected a collection-only broadcast, got {result:?}");
        };
        assert!(document_error_is_no_topic_peer);
    }

    #[test]
    fn no_peer_on_either_topic_reports_no_subscribers() {
        let result = classify_publishes(&broadcast(), &no_topic_peer(), &no_topic_peer()).unwrap();

        assert_eq!(result, BroadcastResult::NoSubscribers);
    }

    fn topics_full() -> Result<MessageId> {
        Err(Error::TopicsFull("topic table full".to_string()))
    }

    #[test]
    fn classify_collection_only_publish_handles_success_no_peer_topics_full_and_error() {
        assert_eq!(
            classify_collection_only_publish(&broadcast(), &published()).unwrap(),
            BroadcastResult::Success
        );
        assert_eq!(
            classify_collection_only_publish(&broadcast(), &no_topic_peer()).unwrap(),
            BroadcastResult::NoSubscribers
        );
        let full = classify_collection_only_publish(&broadcast(), &topics_full()).unwrap_err();
        assert!(full.is_topics_full(), "expected TopicsFull, got {full:?}");
        let other = classify_collection_only_publish(
            &broadcast(),
            &Err(Error::Transport("closed".to_string())),
        )
        .unwrap_err();
        assert!(matches!(other, Error::TopicPublish(_)), "got {other:?}");
    }

    #[test]
    fn topics_full_on_either_topic_survives_as_typed_error() {
        let doc_only_full =
            classify_publishes(&broadcast(), &topics_full(), &published()).unwrap_err();
        assert!(doc_only_full.is_topics_full(), "got {doc_only_full:?}");

        let col_only_full =
            classify_publishes(&broadcast(), &published(), &topics_full()).unwrap_err();
        assert!(col_only_full.is_topics_full(), "got {col_only_full:?}");

        let mixed_doc_full =
            classify_publishes(&broadcast(), &topics_full(), &no_topic_peer()).unwrap_err();
        assert!(mixed_doc_full.is_topics_full(), "got {mixed_doc_full:?}");

        let mixed_col_full =
            classify_publishes(&broadcast(), &no_topic_peer(), &topics_full()).unwrap_err();
        assert!(mixed_col_full.is_topics_full(), "got {mixed_col_full:?}");

        let both_full =
            classify_publishes(&broadcast(), &topics_full(), &topics_full()).unwrap_err();
        assert!(both_full.is_topics_full(), "got {both_full:?}");
    }
}
