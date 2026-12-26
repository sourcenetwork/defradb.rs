//! Opening a stream: the checks of the HTTP surface, in its order, as the
//! peer's token.

use std::sync::Arc;

use db::stream::delivery::{self, event_filter, DocumentVisibility, SubscriptionRequest};
use db::stream::signing::{check_start, SessionStart, StartRefusal};
use defra_core::RequestContext;
use futures::StreamExt;
use p2p::transport::PeerId;
use query::executor::QueryResponse;

use super::backup_serve::Backup;
use super::ending::TOKEN_EXPIRED;
use super::peer::{NodeCollections, PeerEvents, PeerQueries};
use super::sign_serve::{SignSession, Terms};
use super::StreamOperation;
use crate::rpc::admission::Admission;
use crate::rpc::dispatch::{failed, refused, txn_id, RpcService};
use crate::rpc::frame::{Call, Failure};

/// A stream that passed its checks, with what it delivers.
pub(super) enum Opened {
    Graphql {
        subscription: events::Subscription,
        request: SubscriptionRequest,
        queries: PeerQueries,
    },
    Events {
        subscription: events::Subscription,
        visibility: PeerEvents,
    },
}

/// What a call that delivers items opens.
pub(super) enum Watch {
    Subscribe {
        query: String,
        operation_name: Option<String>,
        variables: Option<serde_json::Value>,
    },
    Events {
        event: Option<String>,
    },
}

/// What a stream call asks for.
pub(super) enum Entry {
    Watch(Watch),
    Sign(SessionStart),
    Backup(Backup),
}

impl From<StreamOperation> for Entry {
    fn from(operation: StreamOperation) -> Self {
        match operation {
            StreamOperation::Subscribe {
                query,
                operation_name,
                variables,
            } => Self::Watch(Watch::Subscribe {
                query,
                // An empty name is no name, as over HTTP.
                operation_name: operation_name.filter(|name| !name.is_empty()),
                variables,
            }),
            StreamOperation::Events { event } => Self::Watch(Watch::Events { event }),
            StreamOperation::ClientSign {
                query,
                operation_name,
                variables,
                public_key,
            } => Self::Sign(SessionStart {
                query,
                operation_name: operation_name.filter(|name| !name.is_empty()),
                variables,
                txn_id: None,
                public_key_hex: public_key,
            }),
            StreamOperation::BackupExport(request) => Self::Backup(Backup::Export(request.into())),
            StreamOperation::BackupExportChain => Self::Backup(Backup::ExportChain),
            StreamOperation::BackupImport { length } => Self::Backup(Backup::Import { length }),
        }
    }
}

impl Opened {
    /// The context every query of the stream runs in.
    pub(super) fn context(&self) -> &RequestContext {
        match self {
            Self::Graphql { request, .. } => &request.context,
            Self::Events { visibility, .. } => &visibility.context,
        }
    }
}

impl RpcService {
    /// Whether `peer` is served at all, which no call is read before.
    pub(super) async fn serves_peer(&self, peer: &PeerId) -> Result<(), Failure> {
        self.database
            .require_node_acp(&RequestContext::default().with_remote_peer(peer.as_str()))
            .await
            .map_err(|error| refused(error.to_string()))
    }

    /// The call `body` holds, sent by `peer`, once the node serves `peer`, and
    /// once its lists are within the limit.
    pub(super) async fn begin_stream(
        &self,
        peer: &PeerId,
        body: &[u8],
        admission: &Admission,
    ) -> Result<Call<StreamOperation>, Failure> {
        self.serves_peer(peer).await?;
        let call = Call::<StreamOperation>::decode(body)?;
        admission.list(call.operation.longest_list(), call.operation.may_write())?;
        Ok(call)
    }

    /// Checks `call`, sent by `peer`, and subscribes. The
    /// serving rule is asked again first: the caller registered its listener
    /// before calling, so a change after that is never missed, and `look`
    /// runs once more when the subscription exists.
    pub(super) async fn open_watch(
        &self,
        peer: &PeerId,
        call: Call<Watch>,
    ) -> Result<Opened, Failure> {
        self.serves_peer(peer).await?;
        let in_txn = call.txn.is_some();
        let context = self.context(peer, call.token.as_deref())?;
        if self.database.serves_unguarded(&context).await {
            telemetry::record_p2p_rpc_unguarded_request();
        }
        match call.operation {
            Watch::Subscribe {
                query,
                operation_name,
                variables,
            } => {
                if in_txn {
                    return Err(Failure::new(
                        400,
                        "a subscription cannot run in a transaction",
                    ));
                }
                self.open_graphql(context, query, operation_name, variables)
                    .await
            }
            Watch::Events { event } => {
                if in_txn {
                    return Err(Failure::new(
                        400,
                        "an event stream cannot run in a transaction",
                    ));
                }
                self.open_events(context, event.as_deref()).await
            }
        }
    }

    /// The checks the HTTP surface makes before it upgrades a client-signing
    /// socket, in its order, and then those of the session's start, so the
    /// caller is told why a call is refused; the core takes the start again.
    pub(super) async fn open_sign(
        &self,
        peer: &PeerId,
        token: Option<&str>,
        txn: Option<String>,
        mut start: SessionStart,
    ) -> Result<SignSession, Failure> {
        let context = self.context(peer, token)?;
        if self.database.serves_unguarded(&context).await {
            telemetry::record_p2p_rpc_unguarded_request();
        }
        let caller = context
            .identity()
            .map(|did| identity::Did::new_unchecked(did.to_owned()))
            .ok_or_else(|| Failure::new(401, "client signing requires an authenticated DID"))?;
        let expiration = context.authorization_expiration().ok_or_else(|| {
            Failure::new(401, "client signing requires a verified bearer lifetime")
        })?;
        self.look(&context).await?;
        self.database
            .check_node_access_as(&context, acp::nac::NodePermission::DocumentUpdate)
            .await
            .map_err(|error| refused(error.to_string()))?;
        start.txn_id = txn
            .map(|id| txn_id(&id).map(|id| id.to_string()))
            .transpose()?;
        // The key's text is the signer of every block and part of the document's
        // ID, so the same key spelled in capitals is refused as an invalid one,
        // in the order of the refusals: the mutation, the key, the caller.
        let capitals = start
            .public_key_hex
            .bytes()
            .any(|byte| byte.is_ascii_uppercase());
        match check_start(&start, &caller, self.query_limits) {
            Err(StartRefusal::Mutation) => {
                return Err(Failure::new(400, StartRefusal::Mutation.to_string()))
            }
            _ if capitals => return Err(Failure::new(400, StartRefusal::InvalidKey.to_string())),
            Err(refusal) => return Err(Failure::new(400, refusal.to_string())),
            Ok(_) => {}
        }
        Ok(SignSession {
            // The context names no signer, so the session's own is the only one.
            context: context.with_signing_override(None),
            executor: self.executor.clone(),
            terms: Terms {
                caller,
                expiration,
                start,
                limits: self.query_limits,
            },
        })
    }

    async fn open_graphql(
        &self,
        context: RequestContext,
        query: String,
        operation_name: Option<String>,
        variables: Option<serde_json::Value>,
    ) -> Result<Opened, Failure> {
        // The text's refusal is a fact of the schema, so it comes first, as
        // over HTTP.
        if let Some(refusal) = delivery::refused_open(
            &query,
            variables.as_ref(),
            operation_name.as_deref(),
            self.query_limits,
        ) {
            return Err(first_error(refusal).await);
        }
        let collection_id = delivery::subscription_collection_id(
            Some(&NodeCollections(self.database.clone())),
            &query,
            variables.as_ref(),
            operation_name.as_deref(),
            self.query_limits,
        )
        .await;
        let subscription = self.subscribe(&[events::EventName::Update], true)?;
        self.look(&context).await?;
        self.executor
            .check_subscription_access_as(
                &context,
                &query,
                variables.as_ref(),
                operation_name.as_deref(),
            )
            .await
            .map_err(failed)?;
        let identity = context
            .identity()
            .map(|did| identity::Did::new_unchecked(did.to_owned()));
        Ok(Opened::Graphql {
            subscription,
            request: SubscriptionRequest {
                query,
                operation_name,
                variables,
                identity,
                context,
                limits: self.query_limits,
                collection_id,
            },
            queries: PeerQueries {
                executor: self.executor.clone(),
            },
        })
    }

    async fn open_events(
        &self,
        context: RequestContext,
        event: Option<&str>,
    ) -> Result<Opened, Failure> {
        let filter = event_filter(event).map_err(|error| Failure::new(400, error.to_string()))?;
        let subscription = self.subscribe(&filter.events, false)?;
        self.look(&context).await?;
        for permission in filter.permissions {
            self.database
                .check_node_access_as(&context, *permission)
                .await
                .map_err(|error| refused(error.to_string()))?;
        }
        let identity = context
            .identity()
            .map(|did| identity::Did::new_unchecked(did.to_owned()));
        let documents = DocumentVisibility::new(
            PeerQueries {
                executor: self.executor.clone(),
            },
            Some(NodeCollections(self.database.clone())),
            identity,
            context.clone(),
            self.client.serves_document_acp(),
        );
        Ok(Opened::Events {
            subscription,
            visibility: PeerEvents {
                database: Arc::clone(&self.database),
                context,
                documents,
            },
        })
    }

    fn subscribe(
        &self,
        names: &[events::EventName],
        closing_on_overflow: bool,
    ) -> Result<events::Subscription, Failure> {
        let bus = self
            .database
            .event_bus()
            .ok_or_else(|| Failure::new(503, "event bus is not available for subscriptions"))?;
        Ok(match closing_on_overflow {
            true => bus.subscribe_closing_on_overflow(names),
            false => bus.subscribe(names),
        })
    }

    /// The serving rule again, and the token's end, read after listening.
    pub(super) async fn look(&self, context: &RequestContext) -> Result<(), Failure> {
        self.database
            .require_node_acp(context)
            .await
            .map_err(|error| refused(error.to_string()))?;
        match context.authorization_valid_now() {
            true => Ok(()),
            false => Err(Failure::new(403, TOKEN_EXPIRED)),
        }
    }
}

/// The error of a refused text, which the delivery sends as a response.
async fn first_error<S>(refusal: S) -> Failure
where
    S: futures::Stream<Item = delivery::DeliveryFrame<QueryResponse>>,
{
    let mut refusal = std::pin::pin!(refusal);
    while let Some(frame) = refusal.next().await {
        if let delivery::DeliveryFrame::Error(response) = frame {
            if let Some(error) = response.errors.into_iter().next() {
                return query::error::ErrorAnswer::of_message(error.message).into();
            }
        }
    }
    Failure::new(400, "the subscription is refused")
}
