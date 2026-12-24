use std::sync::Arc;
use std::time::Duration;

use events::EventName;
use query::subscription::{
    open_failure, response_has_data, skipped_updates, subscription_accepts_collection,
    subscription_accepts_doc_id, subscription_accepts_origin, subscription_collection_filter,
    subscription_collection_name, subscription_doc_ids, subscription_to_scoped_query,
    validate_subscription, OpenFailure,
};
use rapidhash::{HashMapExt, RapidHashMap};
use regolith::sync::Atom;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

#[path = "subscription_error_sse.rs"]
mod error_sse;

/// How long reading a subscription waits for each event it still expects.
const EVENT_WAIT: Duration = Duration::from_secs(10);
/// How long it waits for one more event when it expects none or no count.
const IDLE_WAIT: Duration = Duration::from_millis(500);
/// How long an SSE subscription stream may stay open.
const STREAM_LIFETIME: Duration = Duration::from_secs(600);

/// Starts a GraphQL subscription, or finishes one and checks the events it received.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "query")]
    pub request: Option<Text>,
    /// The subscription's variables, sent with it and with every event's query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_count: Option<i64>,
    pub subscription: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    /// Check the exact error envelope of an HTTP open, without keeping a stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_http_error: Option<SubscriptionHttpError>,
    /// The client origin tag the subscription carries (the `x-defradb-origin`
    /// header over HTTP): it skips the updates requests with the same tag
    /// made. Go has no such tag and ignores the header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// On the read: how many updates the node's subscriptions skipped, before
    /// any query, for coming from a collection they do not read, while this
    /// one was open. The count is `query::subscription::skipped_updates`, so
    /// it is read from a Rust node running in this process (the in-process
    /// client and the Rust HTTP server); a Go node keeps no such count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_skipped: Option<u64>,
    #[serde(flatten)]
    pub common: Common,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionHttpError {
    pub operation_name: Option<String>,
    pub transport: SubscriptionTransport,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubscriptionTransport {
    Json,
    Sse,
}

impl SubscriptionHttpError {
    fn check_response(&self, response: &net::http::Response) -> crate::Result<()> {
        let expected = match self.transport {
            SubscriptionTransport::Json => "application/json",
            SubscriptionTransport::Sse => "text/event-stream",
        };
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok());
        if response.status() != net::http::StatusCode::OK
            || !content_type.is_some_and(|value| value.split(';').next() == Some(expected))
        {
            return Err(Failure::operation(format!(
                "expected HTTP 200 {expected}, got {} {content_type:?}",
                response.status(),
            )));
        }
        Ok(())
    }

    fn check_body(&self, value: &Value) -> crate::Result<Value> {
        if value["errors"][0]["message"].as_str() != Some(self.message.as_str()) {
            return Err(Failure::operation(format!(
                "expected the first GraphQL error to be {:?}, got {value}",
                self.message,
            )));
        }
        Ok(json!({"data": null}))
    }
}

/// An open subscription: the node's update events since it opened, and the
/// query each one answers, as the HTTP API's SSE stream runs it.
pub struct OpenSubscription {
    node: String,
    query: String,
    variables: Option<Value>,
    scope: crate::node_scope::NodeScope,
    expected: Option<usize>,
    /// The stable ID of the collection the root selection reads, resolved
    /// once at open as `graphql_sse` and the FFI `subscribe` resolve it, so a
    /// collection changed between open and read does not move the filter.
    collection_id: Option<String>,
    /// [`skipped_updates`] when the open finished, before any write the
    /// scenario makes for it.
    skipped_at_open: u64,
    source: Source,
    /// A response the HTTP stream sent while the open waited for its check.
    first: Option<Value>,
}

/// Where an open subscription's responses come from.
enum Source {
    /// The in-process node's update events, each answered here.
    Node(events::SubscriptionReceiver),
    /// The `next` events of the node's SSE stream, read on the network edge
    /// until the stream ends or `reader` is aborted.
    Http {
        responses: async_channel::Receiver<Result<Value, String>>,
        reader: edge::Task<()>,
    },
}

/// The test's open subscriptions by name. Shared by every clone of the state.
#[derive(Clone, Default)]
pub struct Subscriptions(Arc<Atom<RapidHashMap<String, Arc<OpenSubscription>>>>);

impl Subscriptions {
    fn open(&self, name: &str, subscription: OpenSubscription) {
        let subscription = Arc::new(subscription);
        self.0.rcu(|open| {
            let mut next = open.clone();
            next.insert(name.to_owned(), subscription.clone());
            next
        });
    }

    fn take(&self, name: &str) -> Option<Arc<OpenSubscription>> {
        let mut taken = None;
        self.0.rcu(|open| {
            let mut next = RapidHashMap::with_capacity(open.len());
            for (key, value) in open {
                match key == name {
                    true => taken = Some(value.clone()),
                    false => drop(next.insert(key.clone(), value.clone())),
                }
            }
            next
        });
        taken
    }
}

impl Op for SubscriptionRequest {
    const GRAPHQL: bool = true;

    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        if self.expected_http_error.is_some()
            && (self.request.is_none()
                || !matches!(
                    state.client_type(),
                    ClientType::RustHttp | ClientType::GoHttp
                ))
        {
            return Err(Failure::unsupported(
                "expectedHttpError requires an HTTP subscription open",
            ));
        }
        let identity = self.common.client_identity(Self::name())?;
        match (&self.request, state.client_type()) {
            (Some(_), ClientType::Cli) => Err(Failure::unsupported(format!(
                "{} over the CLI, which has no subscription stream",
                Self::name()
            ))),
            (Some(query), ClientType::InProcess) => self.open(state, query.as_str(), identity),
            (Some(query), _) => self.open_http(state, query.as_str(), identity),
            (None, _) => self.read(state),
        }
    }
}

impl SubscriptionRequest {
    fn open(&self, state: &State, query: &str, identity: Option<u64>) -> crate::Result<Value> {
        validate_subscription(query, None).map_err(|e| Failure::operation(e.to_string()))?;
        let node = state.node_on(self.common.node())?;
        let events = node.subscribe(&[EventName::Update]).into_receiver();
        // Subscribed first, then checked once as a plain request, as the
        // HTTP stream opens: an invalid request fails the open.
        let response = state.block_on(
            state
                .scope_as(None, identity)
                .scoped(&node)
                .execute_request(self.with_variables(query::QueryRequest::new(query))),
        );
        if let Some(OpenFailure::Invalid(error)) = open_failure(&response) {
            return Err(Failure::operation(error));
        }
        // Resolved as the HTTP stream resolves it; a lookup that fails fails
        // the open rather than silently filtering nothing.
        let collection_id = match subscription_collection_name(query, self.variables.as_ref(), None)
        {
            Some(name) => node
                .get_collection(&name)
                .map_err(|e| Failure::operation(e.to_string()))?
                .as_ref()
                .and_then(subscription_collection_filter),
            None => None,
        };
        self.keep(
            state,
            query,
            identity,
            collection_id,
            Source::Node(events),
            None,
        );
        Ok(json!({ "data": null }))
    }

    fn with_variables(&self, request: query::QueryRequest) -> query::QueryRequest {
        match &self.variables {
            Some(variables) => request.with_variables(variables.clone()),
            None => request,
        }
    }

    /// Open the subscription as the HTTP API serves it: a GraphQL request
    /// answered with a server-sent event stream, whose `next` events a task
    /// on the network edge reads until the stream ends.
    fn open_http(&self, state: &State, query: &str, identity: Option<u64>) -> crate::Result<Value> {
        let base = state.url_on(self.common.node())?;
        let url = format!("{base}/api/v0/graphql");
        let token = identity.map(|seed| {
            cli::commands::client::generate_auth_token(
                &crate::scenario::identity::private_key_hex(seed),
                &base,
            )
            .expect("a token for a test identity")
        });
        let origin = self.origin.clone();
        let mut body = match &self.variables {
            Some(variables) => json!({ "query": query, "variables": variables }),
            None => json!({ "query": query }),
        };
        if let Some(name) = self
            .expected_http_error
            .as_ref()
            .and_then(|check| check.operation_name.as_ref())
        {
            body["operationName"] = json!(name);
        }
        let edge = network_edge();
        let response = state
            .block_on(edge.spawn({
                let edge = edge.clone();
                async move {
                    let mut request = net::http::Client::new(edge)
                        .post(&url)
                        .header("Accept", "text/event-stream")
                        .timeout(STREAM_LIFETIME)
                        .json(&body);
                    if let Some(token) = token {
                        request = request.bearer_auth(token);
                    }
                    if let Some(origin) = origin {
                        request =
                            request.header(defra_http::auth_middleware::ORIGIN_HEADER_NAME, origin);
                    }
                    request.send().await
                }
            }))
            .expect("run on the network edge")
            .map_err(|e| Failure::operation(e.to_string()))?;
        if let Some(check) = &self.expected_http_error {
            check.check_response(&response)?;
            if check.transport == SubscriptionTransport::Json {
                let body = state
                    .block_on(edge.spawn(response.json::<Value>()))
                    .expect("run on the network edge")
                    .map_err(|error| Failure::operation(error.to_string()))?;
                return check.check_body(&body);
            }
            let body = state
                .block_on(
                    edge.spawn(error_sse::read_sse_error(response))
                        .within(EVENT_WAIT),
                )
                .map_err(|error| Failure::operation(error.to_string()))?
                .map_err(|error| Failure::operation(error.to_string()))?;
            return check.check_body(&body);
        }
        if !response.status().is_success() {
            let text = state
                .block_on(edge.spawn(response.text()))
                .expect("run on the network edge")
                .unwrap_or_default();
            return Err(Failure::operation(text));
        }
        let (sender, responses) = async_channel::unbounded();
        let reader = edge.spawn(read_events(response, sender));
        // The stream's open check sends a refusal as its first event, before
        // any update; a valid stream sends nothing until one. An open that
        // expects a refusal waits for it as long as for any expected event,
        // so a loaded server's late refusal is not taken for an idle stream.
        let first_wait = if self.expected_error.is_some() {
            EVENT_WAIT
        } else {
            IDLE_WAIT
        };
        let first = match state.block_on(workers::timeout(first_wait, responses.recv())) {
            Ok(Ok(Err(error))) => return Err(Failure::operation(error)),
            Ok(Ok(Ok(response))) => match response.get("errors").filter(|e| !e.is_null()) {
                Some(errors) => {
                    reader.abort();
                    let first = errors
                        .get(0)
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .map_or_else(|| errors.to_string(), str::to_owned);
                    return Err(Failure::operation(first));
                }
                None => Some(response),
            },
            _ => None,
        };
        // The HTTP API's stream resolves its collection itself; the mirror is
        // not consulted, so this passes none.
        self.keep(
            state,
            query,
            identity,
            None,
            Source::Http { responses, reader },
            first,
        );
        Ok(json!({ "data": null }))
    }

    fn keep(
        &self,
        state: &State,
        query: &str,
        identity: Option<u64>,
        collection_id: Option<String>,
        source: Source,
        first: Option<Value>,
    ) {
        state.subscriptions.open(
            &self.subscription,
            OpenSubscription {
                node: self.common.node().to_owned(),
                query: query.to_owned(),
                variables: self.variables.clone(),
                scope: state
                    .scope_as(None, identity)
                    .with_origin(self.origin.clone()),
                expected: self.expected_count.and_then(|n| usize::try_from(n).ok()),
                collection_id,
                skipped_at_open: skipped_updates(),
                source,
                first,
            },
        );
    }

    /// The responses the subscription delivered: one per update to a document
    /// it selects, each the query scoped to that document's new head.
    fn read(&self, state: &State) -> crate::Result<Value> {
        let open = state
            .subscriptions
            .take(&self.subscription)
            .ok_or_else(|| {
                Failure::operation(format!("no open subscription {}", self.subscription))
            })?;
        let delivered = match &open.source {
            Source::Node(events) => self.read_node(state, &open, events)?,
            Source::Http { responses, reader } => {
                let delivered = read_http(state, &open, responses);
                reader.abort();
                delivered?
            }
        };
        if let Some(expected) = self.expected_skipped {
            // Each stream handles its updates in order, so once it delivered
            // an update written after the skipped ones, they are counted.
            if state.node(&open.node)?.embedded().is_none() {
                return Err(Failure::unsupported(
                    "expectedSkipped on a Go node, which counts no skipped updates",
                ));
            }
            let skipped = skipped_updates() - open.skipped_at_open;
            if skipped != expected {
                return Err(Failure::operation(format!(
                    "subscription {} skipped {skipped} updates of another collection, expected {expected}",
                    self.subscription
                )));
            }
        }
        Ok(json!({ "data": { "events": delivered } }))
    }

    fn read_node(
        &self,
        state: &State,
        open: &OpenSubscription,
        events: &events::SubscriptionReceiver,
    ) -> crate::Result<Vec<Value>> {
        let node = state.node_on(&open.node)?;
        let doc_ids = subscription_doc_ids(&open.query, open.variables.as_ref(), None);
        let mut delivered = Vec::new();
        while open.wants_more(delivered.len()) {
            let Ok(Some(message)) = state.block_on(workers::timeout(open.wait(), events.recv()))
            else {
                break;
            };
            let Some(update) = message.as_update() else {
                continue;
            };
            if !subscription_accepts_origin(open.scope.origin.as_deref(), update.origin.as_deref())
                || !subscription_accepts_collection(
                    open.collection_id.as_deref(),
                    update.observation_collection_id(),
                )
                || !subscription_accepts_doc_id(doc_ids.as_deref(), &update.doc_id)
            {
                continue;
            }
            let scoped = subscription_to_scoped_query(
                &open.query,
                &update.doc_id,
                update.commit().map(ToString::to_string).as_deref(),
                None,
            )
            .map_err(|e| Failure::operation(e.to_string()))?;
            let mut request = query::QueryRequest::new(scoped);
            if let Some(variables) = &open.variables {
                request = request.with_variables(variables.clone());
            }
            let response = state.block_on(open.scope.scoped(&node).execute_request(request));
            if response_has_data(&response) {
                delivered.push(json!({ "data": response.data }));
            }
        }
        Ok(delivered)
    }
}

impl OpenSubscription {
    /// Whether a read that has `delivered` responses waits for another. One
    /// that expects none still waits for a first, so it sees an unwanted one.
    fn wants_more(&self, delivered: usize) -> bool {
        self.expected
            .is_none_or(|expected| delivered < expected.max(1))
    }

    /// How long a read waits for the next response.
    fn wait(&self) -> Duration {
        match self.expected {
            None | Some(0) => IDLE_WAIT,
            Some(_) => EVENT_WAIT,
        }
    }
}

/// The `next` responses an SSE subscription delivered, as the in-process
/// read returns them; a response with errors fails the read with them.
fn read_http(
    state: &State,
    open: &OpenSubscription,
    responses: &async_channel::Receiver<Result<Value, String>>,
) -> crate::Result<Vec<Value>> {
    let mut delivered: Vec<Value> = open
        .first
        .iter()
        .map(|response| json!({ "data": response.get("data").cloned().unwrap_or(Value::Null) }))
        .collect();
    while open.wants_more(delivered.len()) {
        let Ok(Ok(response)) = state.block_on(workers::timeout(open.wait(), responses.recv()))
        else {
            break;
        };
        let response = response.map_err(Failure::operation)?;
        if let Some(errors) = response.get("errors").filter(|errors| !errors.is_null()) {
            return Err(Failure::operation(errors.to_string()));
        }
        delivered.push(json!({ "data": response.get("data").cloned().unwrap_or(Value::Null) }));
    }
    Ok(delivered)
}

/// Read the SSE stream `response`, sending the data of each `next` event,
/// until the stream completes or closes; a failed read is sent as its error.
async fn read_events(
    mut response: net::http::Response,
    sender: async_channel::Sender<Result<Value, String>>,
) {
    let mut buffer = Vec::new();
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => return,
            Err(error) => {
                let _ = sender.send(Err(error.to_string())).await;
                return;
            }
        };
        buffer.extend(chunk.iter().copied().filter(|byte| *byte != b'\r'));
        while let Some(end) = buffer.windows(2).position(|pair| pair == b"\n\n") {
            let frame: Vec<u8> = buffer.drain(..end + 2).collect();
            let event = String::from_utf8_lossy(&frame);
            let (mut name, mut data) = ("message", Vec::new());
            for line in event.lines() {
                if let Some(value) = line.strip_prefix("event:") {
                    name = if value.trim() == "next" {
                        "next"
                    } else {
                        "other"
                    };
                } else if let Some(value) = line.strip_prefix("data:") {
                    data.push(value.trim_start());
                }
            }
            if name != "next" {
                continue;
            }
            let Ok(value) = serde_json::from_str(&data.join("\n")) else {
                continue;
            };
            if sender.send(Ok(value)).await.is_err() {
                return;
            }
        }
    }
}

impl Action for SubscriptionRequest {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
