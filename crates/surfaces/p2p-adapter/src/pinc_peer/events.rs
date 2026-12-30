//! Handing a pinc endpoint's transport events to its coordinator.

use std::sync::Arc;

use defra_pinc::{PincSyncCoordinator, PincTransport};
use p2p::sync::DispatchAdmission;
use p2p::{DynTransport, P2PTransport, TransportEvent};

use crate::manage::hooks::ManageHooksCell;

use super::application_topics::ApplicationTopics;

type Events =
    p2p::sync::DispatchReceiver<TransportEvent<<PincTransport as P2PTransport>::ResponseToken>>;

/// Dispatch every transport event, as a service on `edge`. Peer lifecycle is
/// published to the event bus and re-arms retries; searchable-encryption and
/// management traffic is served here; everything else goes to the
/// coordinator.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_event_handler(
    events: Events,
    coordinator: Arc<PincSyncCoordinator>,
    store: Arc<storage::DynStore>,
    retry_peers: storage::stores::Peerstore,
    event_bus: Arc<dyn events::Bus>,
    transport: DynTransport,
    application_topics: ApplicationTopics,
    manage_hooks: ManageHooksCell,
    se_correlator: p2p::SeQueryCorrelator,
    view_pusher: Arc<crate::view_push::ViewPusher>,
    edge: &edge::Edge,
) -> edge::Service {
    edge.spawn_service(async move {
        let dispatcher = Arc::clone(&coordinator);
        dispatcher
            .run_event_dispatcher(events, move |event, admission| {
                let coordinator = Arc::clone(&coordinator);
                let store = Arc::clone(&store);
                let retry_peers = retry_peers.clone();
                let event_bus = Arc::clone(&event_bus);
                let transport = transport.clone();
                let application_topics = application_topics.clone();
                let manage_hooks = manage_hooks.clone();
                let se_correlator = se_correlator.clone();
                let view_pusher = Arc::clone(&view_pusher);
                async move {
                    if matches!(event, TransportEvent::PeerConnected(_)) {
                        view_pusher.peer_connected();
                    }
                    publish_peer_lifecycle(&event, event_bus.as_ref(), &retry_peers).await;

                    let view_broadcast = match &event {
                        TransportEvent::GossipRawMessage {
                            source,
                            topic,
                            data,
                            ..
                        } if crate::view_push::ViewPusher::is_view_topic(topic) => {
                            Some((source.clone(), data.clone()))
                        }
                        _ => None,
                    };
                    if let Some((source, data)) = view_broadcast {
                        drop(event);
                        view_pusher.receive_broadcast(&source, &data).await;
                        return;
                    }

                    let Some(event) = application_topics.route(event) else {
                        return;
                    };
                    let event = event.into_dyn();

                    if admission != DispatchAdmission::Admitted {
                        if let Err(error) = coordinator
                            .handle_transport_event_with_admission(event, admission)
                            .await
                        {
                            tracing::debug!(%error, "rejected saturated pinc request");
                        }
                        return;
                    }

                    let event = match event {
                        TransportEvent::SEArtifactsReceived { peer_id, data } => {
                            let doc_ids = db::merge::se::serve::handle_artifacts_received(
                                &store,
                                retry_peers.pool(),
                                &peer_id.to_string(),
                                &data,
                            )
                            .await;
                            for doc_id in doc_ids {
                                event_bus.publish(events::Message::se_artifact_received(
                                    events::SEArtifactReceivedData { doc_id },
                                ));
                            }
                            return;
                        }
                        TransportEvent::SEQueryRequest {
 peer_id,
 request,
 token,
 } => {
                            db::merge::se::serve::handle_query_request(
                                &store,
                                retry_peers.pool(),
                                &transport,
                                peer_id,
                                request, token,
                            )
                            .await;
                            return;
                        }
                        TransportEvent::SEQueryReply { reply, .. } => {
                            se_correlator.deliver(reply);
                            return;
                        }
                        TransportEvent::ManageRequest {
 peer_id,
 request,
 token,
 } => {
                            match manage_hooks.get() {
                                Some(hooks) => {
                                    crate::manage::serve::serve_manage_request(
                                        hooks, &transport, &peer_id, request, token,
                                    )
                                    .await
                                }
                                None => tracing::debug!(%peer_id, "manage request before hooks ready; dropping"),
                            }
                            return;
                        }
                        TransportEvent::ManageQueryRequest {
 peer_id,
 request,
 token,
 } => {
                            match manage_hooks.get() {
                                Some(hooks) => {
                                    crate::manage::serve::serve_manage_query_request(
                                        hooks, &transport, &peer_id, request, token,
                                    )
                                    .await
                                }
                                None => tracing::debug!(%peer_id, "manage query request before hooks ready; dropping"),
                            }
                            return;
                        }
                        TransportEvent::ManageReply { reply, .. } => {
                            if let Some(hooks) = manage_hooks.get() {
                                hooks.correlator.deliver(reply);
                            }
                            return;
                        }
                        TransportEvent::ManageQueryReply { reply, .. } => {
                            if let Some(hooks) = manage_hooks.get() {
                                hooks.query_correlator.deliver(reply);
                            }
                            return;
                        }
                        other => other,
                    };

                    let event_kind = event.kind();
                    if let Err(error) = coordinator
                        .handle_transport_event_with_admission(event, admission)
                        .await
                    {
                        if error.is_rate_limited() {
                            tracing::debug!(event_kind, %error, "P2P rate-limited");
                        } else if error.is_arrival_refusal() {
                            tracing::debug!(event_kind, %error, "P2P push refused");
                        } else if error.is_retriable() {
                            tracing::warn!(event_kind, %error, "P2P transport event lost a transaction conflict");
                        } else {
                            tracing::error!(event_kind, %error, "P2P event handler error");
                        }
                    }
                }
            })
            .await;
    })
}

async fn publish_peer_lifecycle<T>(
    event: &TransportEvent<T>,
    event_bus: &dyn events::Bus,
    retry_peers: &storage::stores::Peerstore,
) {
    match event {
        TransportEvent::PeerConnected(peer_id) => {
            tracing::info!("Peer connected (pinc): {peer_id}");
            crate::activate_retry_peer(retry_peers, peer_id).await;
            publish_peer_connection(event_bus, peer_id, true);
        }
        TransportEvent::PeerDisconnected(peer_id) => {
            tracing::info!("Peer disconnected (pinc): {peer_id}");
            publish_peer_connection(event_bus, peer_id, false);
        }
        TransportEvent::PeerSubscribed { peer_id, topic } => {
            publish_topic_peer(event_bus, peer_id, topic, "JOINED");
        }
        TransportEvent::PeerUnsubscribed { peer_id, topic } => {
            publish_topic_peer(event_bus, peer_id, topic, "LEFT");
        }
        TransportEvent::PeersLearned { peer_id } => {
            event_bus.publish(events::Message::peers_learned(events::PeersLearnedData {
                peer_id: peer_id.to_string(),
            }));
        }
        _ => {}
    }
}

fn publish_peer_connection(
    event_bus: &dyn events::Bus,
    peer_id: &p2p::transport::PeerId,
    connected: bool,
) {
    event_bus.publish(events::Message::peer_connection(
        events::PeerConnectionData {
            peer_id: peer_id.to_string(),
            connected,
        },
    ));
}

fn publish_topic_peer(
    event_bus: &dyn events::Bus,
    peer_id: &p2p::transport::PeerId,
    topic: &str,
    event_type: &str,
) {
    event_bus.publish(events::Message::topic_peer_event(
        events::TopicPeerEventData {
            peer_id: peer_id.to_string(),
            topic: topic.to_string(),
            event_type: event_type.to_string(),
        },
    ));
}
