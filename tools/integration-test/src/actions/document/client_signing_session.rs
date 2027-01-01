use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_tungstenite::tungstenite::Message;
use crypto::{Key as _, PrivateKey as _};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

use crate::client_type::{network_edge, ClientType};
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

/// How the client breaks the signing conversation, if it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SigningMisstep {
    /// Answers the first wave, then sends the same answer again.
    AnswerTwice,
    /// Sends an answer for wave 9 before the server asks for any wave.
    UnrequestedWave,
    /// Answers the first wave with a signature over a block it was not asked to sign.
    ForeignBlock,
    /// Sends a WebSocket ping before answering the first wave.
    PingBeforeAnswer,
    /// Sends a WebSocket ping before the session's start.
    PingBeforeStart,
    /// Sends a second start between two waves, which ends the socket.
    SecondStartBetweenWaves,
    /// Writes its start's public key in capital letters.
    KeyInCapitals,
}

/// Creates one document over the HTTP client-signing WebSocket, signing every
/// block the server asks for with a fresh Ed25519 identity, and breaking the
/// conversation as `misstep` says. Only the Rust HTTP server serves the route.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientSigningSession {
    pub request: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_batches: Vec<Vec<Value>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub check_closed_after_refusal: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reverse_batch_response: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub misstep: Option<SigningMisstep>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for ClientSigningSession {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }

    fn run(&self, state: &State) -> Result<Value, Failure> {
        if state.client_type() != ClientType::RustHttp {
            return Err(Failure::unsupported(format!(
                "{} under {:?}",
                Self::name(),
                state.client_type()
            )));
        }
        let url = state.url_on(self.common.node())?;
        let schema = if self.approved_batches.is_empty() {
            None
        } else {
            let node = state.node(self.common.node())?;
            Some(
                node.embedded()
                    .ok_or_else(|| Failure::operation("expected a Rust HTTP node".into()))?
                    .get_collection("Users")
                    .map_err(|error| Failure::operation(error.to_string()))?
                    .ok_or_else(|| Failure::operation("missing Users schema".into()))?,
            )
        };
        let request = self.request.clone();
        let misstep = self.misstep;
        let batches = self.approved_batches.clone();
        let check_closed = self.check_closed_after_refusal;
        let reverse_response = self.reverse_batch_response;
        let response = state
            .block_on(network_edge().spawn(converse(
                url,
                request,
                misstep,
                schema,
                batches,
                check_closed,
                reverse_response,
            )))
            .map_err(|error| Failure::operation(error.to_string()))?
            .map_err(Failure::operation)?;
        let errors = response["errors"].as_array().cloned().unwrap_or_default();
        if !errors.is_empty() {
            let messages = errors
                .iter()
                .map(|error| error["message"].as_str().unwrap_or_default())
                .collect::<Vec<_>>();
            return Err(Failure::operation(messages.join("; ")));
        }
        Ok(response["data"].clone())
    }
}

async fn converse(
    url: String,
    request: String,
    misstep: Option<SigningMisstep>,
    schema: Option<schema::CollectionVersion>,
    batches: Vec<Vec<Value>>,
    check_closed: bool,
    reverse_response: bool,
) -> Result<Value, String> {
    let private = crypto::generate_ed25519().map_err(|error| error.to_string())?;
    let public_key_hex = hex::encode(private.public_key().raw());
    let identity = identity::RawIdentity::from_bytes(crypto::KeyType::Ed25519, private.raw())
        .map_err(|error| error.to_string())?;
    let audience = url
        .strip_prefix("http://")
        .unwrap_or(&url)
        .trim_end_matches('/')
        .to_owned();
    let token = identity::new_token(&identity, Duration::from_secs(60), Some(audience), None)
        .map_err(|error| error.to_string())?;
    let token = String::from_utf8(token).map_err(|error| error.to_string())?;
    let endpoint = format!(
        "ws://{}/api/v0/graphql/client-sign",
        url.strip_prefix("http://").unwrap_or(&url)
    );
    let handshake =
        defra_http::client_signed::websocket_request(&endpoint, &format!("Bearer {token}"))
            .map_err(|error| error.to_string())?;
    let stream = net::connect(handshake.uri())
        .await
        .map_err(|error| error.to_string())?;
    let config = defra_http::client_signed::websocket_config();
    let (mut socket, _) =
        async_tungstenite::client_async_with_config(handshake, stream, Some(config))
            .await
            .map_err(|error| error.to_string())?;
    if let Some(schema) = schema {
        let config = defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Ed25519,
            private_key_bytes: private.raw_owned(),
            public_key_bytes: private.public_key().raw_owned(),
            public_key_hex,
            remote_signer: None,
            signing_authorization: None,
        };
        let wave_count = AtomicUsize::new(0);
        let mut socket = socket.map(|message| {
            message.map(|message| observe_batch_message(message, &wave_count, reverse_response))
        });
        let mut results = Vec::with_capacity(batches.len());
        for inputs in batches {
            let mut graph = db::block::builder::ClientCreateBatchSignatures::from_inputs(
                &crdt::Crdts::default(),
                &schema,
                &inputs,
                &config,
            )
            .map_err(|error| error.to_string())?;
            let request = query::QueryRequest::new(
                "mutation($input: [UsersMutationInputArg!]!) { created: create_Users(input: $input) { _docID } }",
            ).with_variables(json!({"input": inputs}));
            let response = nuclei::time::timeout(
                Duration::from_secs(45),
                defra_http::client_signed::execute_with_socket(
                    &mut socket,
                    request,
                    None,
                    &mut graph,
                ),
            )
            .await
            .map_err(|_| "the signing session went silent".to_owned())?
            .map_err(|error| error.to_string())?;
            if response.has_errors() {
                return Err(format!("{:?}", response.errors));
            }
            let committed = response
                .data
                .as_ref()
                .and_then(|data| data.get("created"))
                .and_then(Value::as_array)
                .ok_or_else(|| "missing create results".to_owned())?;
            let returned = committed.iter().map(|row| row["_docID"].as_str());
            if !returned.eq(graph.doc_ids().iter().map(|id| Some(id.as_str()))) {
                return Err("committed IDs differ from approved IDs".into());
            }
            results.push(json!({
                "documents": committed.len(),
                "waves": wave_count.swap(0, Ordering::Relaxed),
            }));
        }
        return Ok(json!({"data": {"batches": results}}));
    }
    if misstep == Some(SigningMisstep::PingBeforeStart) {
        socket
            .send(Message::Ping(Vec::new().into()))
            .await
            .map_err(|error| error.to_string())?;
    }
    let start_key = if misstep == Some(SigningMisstep::KeyInCapitals) {
        public_key_hex.to_uppercase()
    } else {
        public_key_hex.clone()
    };
    let mut opening = vec![json!({"query": request, "public_key_hex": start_key})];
    if misstep == Some(SigningMisstep::UnrequestedWave) {
        opening.push(json!({"wave": 9, "signatures": []}));
    }
    for value in opening {
        socket
            .send(Message::Text(value.to_string().into()))
            .await
            .map_err(|error| error.to_string())?;
    }
    loop {
        let message = nuclei::time::timeout(Duration::from_secs(30), socket.next())
            .await
            .map_err(|_| "the signing session went silent".to_owned())?
            .ok_or_else(|| "the server closed the signing session".to_owned())?
            .map_err(|error| error.to_string())?;
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
        if let Some(response) = value.get("response") {
            if check_closed {
                let start = json!({"query": request, "public_key_hex": public_key_hex});
                if socket
                    .send(Message::Text(start.to_string().into()))
                    .await
                    .is_ok()
                {
                    match nuclei::time::timeout(Duration::from_secs(5), socket.next()).await {
                        Ok(None | Some(Err(_)) | Some(Ok(Message::Close(_)))) => {}
                        _ => return Err("a refused socket accepted another Start".into()),
                    }
                }
            }
            return Ok(response.clone());
        }
        let wave = value["wave"]
            .as_u64()
            .ok_or_else(|| format!("unexpected signing message {value}"))?;
        if misstep == Some(SigningMisstep::KeyInCapitals) {
            return Err(format!(
                "a signing wave went out for a refused key: {value}"
            ));
        }
        let signatures = value["blocks"]
            .as_array()
            .ok_or_else(|| format!("unexpected signing message {value}"))?
            .iter()
            .map(|block| {
                let block = hex::decode(block.as_str().unwrap_or_default())
                    .map_err(|error| error.to_string())?;
                let signed = match misstep {
                    Some(SigningMisstep::ForeignBlock) if wave == 1 => {
                        b"a block outside the approved graph".to_vec()
                    }
                    _ => block,
                };
                private
                    .sign(&signed)
                    .map(hex::encode)
                    .map_err(|error| error.to_string())
            })
            .collect::<Result<Vec<_>, String>>()?;
        if misstep == Some(SigningMisstep::PingBeforeAnswer) && wave == 1 {
            socket
                .send(Message::Ping(Vec::new().into()))
                .await
                .map_err(|error| error.to_string())?;
        }
        let answer = json!({"wave": wave, "signatures": signatures}).to_string();
        let times = match misstep {
            Some(SigningMisstep::AnswerTwice) if wave == 1 => 2,
            _ => 1,
        };
        for _ in 0..times {
            socket
                .send(Message::Text(answer.clone().into()))
                .await
                .map_err(|error| error.to_string())?;
        }
        if misstep == Some(SigningMisstep::SecondStartBetweenWaves) && wave == 1 {
            // A start for another operation arrives while this one runs.
            socket
                .send(Message::Text(
                    json!({"query": request, "public_key_hex": public_key_hex})
                        .to_string()
                        .into(),
                ))
                .await
                .map_err(|error| error.to_string())?;
        }
    }
}

fn observe_batch_message(message: Message, waves: &AtomicUsize, reverse: bool) -> Message {
    let Message::Text(ref text) = message else {
        return message;
    };
    let Ok(mut value) = serde_json::from_str::<Value>(text) else {
        return message;
    };
    if value.get("wave").is_some() {
        waves.fetch_add(1, Ordering::Relaxed);
    }
    if !reverse {
        return message;
    }
    let Some(rows) = value["response"]["data"]["created"].as_array_mut() else {
        return message;
    };
    rows.reverse();
    Message::Text(value.to_string().into())
}

impl Action for ClientSigningSession {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}
