use std::time::{SystemTime, UNIX_EPOCH};

use ::identity::{Identity as _, IdentityKeyType};
use net::http::header::AUTHORIZATION;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use testo::prelude::*;

use crate::client_type::network_edge;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;

/// The `http.auth` op: sends `request` to the node's GraphQL endpoint, or a
/// `GET` of the API path `get`, with a bearer token client identity
/// `identitySeed` signs, built for the node's host and changed by `claims`,
/// or with `authorization` as the whole header. It answers
/// `{status, data, errors}` for a request the node ran, `{status, body}` for
/// a `get` the node answered, and `{status, error}` for one it refused,
/// whatever the body's format: Go writes the reason as text, Rust as
/// `{"error": ..}`.
///
/// The in-process client presents no token, so it keeps the default `run`
/// and reports `unsupported`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpAuth {
    pub request: String,
    /// An API path (`/api/v0/...`) to `GET` instead of sending `request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get: Option<Text>,
    /// The transaction whose ID to send in `x-defradb-tx`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    /// Claims replacing the valid token's, `null` removing one. `exp`, `nbf`
    /// and `iat` count seconds from now.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub claims: Value,
    /// The `Authorization` header to send instead of a signed token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl HttpAuth {
    fn send(&self, state: &State) -> Result<Value, Failure> {
        if self.common.identity_node.is_some() {
            return Err(Failure::unsupported(format!(
                "{} argument identityNode",
                Self::name()
            )));
        }
        let base = state.url_on(self.common.node())?;
        let host = base
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_owned();
        let authorization = match &self.authorization {
            Some(header) => header.clone(),
            None => format!("Bearer {}", self.token(&host)?),
        };
        let get = self
            .get
            .as_ref()
            .map(|path| format!("{base}{}", path.as_str()));
        let url = format!("{base}/api/v0/graphql");
        let body = json!({ "query": self.request });
        let txn = state.txn_id(self.txn);
        let edge = network_edge();
        let (status, body) = state
            .block_on(edge.clone().spawn(async move {
                let client = net::http::Client::new(edge);
                let mut request = match get {
                    Some(url) => client.get(&url),
                    None => client.post(&url).json(&body),
                };
                if let Some(txn) = txn {
                    request = request.header("x-defradb-tx", txn);
                }
                let response = request
                    .header(AUTHORIZATION, authorization)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = response.status().as_u16();
                let body = response.bytes().await.map_err(|e| e.to_string())?;
                Ok::<_, String>((status, body))
            }))
            .expect("run on the network edge")
            .map_err(Failure::operation)?;
        let parsed = serde_json::from_slice::<Value>(&body).ok();
        Ok(match (status, parsed) {
            (200..=299, Some(result)) if self.get.is_some() => json!({
                "status": status,
                "body": result,
            }),
            (200..=299, Some(result)) => json!({
                "status": status,
                "data": result["data"],
                "errors": result["errors"],
            }),
            (_, Some(Value::Object(refusal))) if refusal.contains_key("error") => {
                json!({ "status": status, "error": refusal["error"] })
            }
            _ => json!({
                "status": status,
                "error": String::from_utf8_lossy(&body).trim(),
            }),
        })
    }

    /// A token client identity `identitySeed` signs for `host`, with
    /// [`Self::claims`] applied.
    fn token(&self, host: &str) -> Result<String, Failure> {
        let seed = self
            .common
            .identity_seed
            .ok_or_else(|| Failure::operation(format!("{} signs as identitySeed", Self::name())))?;
        let signer = crate::scenario::identity::identity(seed);
        let key_type = IdentityKeyType::try_from(signer.pub_key().key_type())
            .map_err(|e| Failure::operation(e.to_string()))?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_secs() as i64;
        let mut claims: Map<String, Value> = Map::new();
        claims.insert("sub".into(), signer.pub_key().to_hex_string().into());
        claims.insert(
            "iss".into(),
            signer
                .did()
                .map_err(|e| Failure::operation(e.to_string()))?
                .to_string()
                .into(),
        );
        claims.insert("exp".into(), (now + 300).into());
        claims.insert("nbf".into(), now.into());
        claims.insert("iat".into(), now.into());
        claims.insert("aud".into(), json!([host]));
        claims.insert("key_type".into(), key_type.to_string().into());
        if let Value::Object(changes) = &self.claims {
            for (claim, value) in changes {
                let value = match (claim.as_str(), value.as_i64()) {
                    ("exp" | "nbf" | "iat", Some(offset)) => (now + offset).into(),
                    _ => value.clone(),
                };
                match value {
                    Value::Null => claims.remove(claim),
                    value => claims.insert(claim.clone(), value),
                };
            }
        }
        let token = ::identity::sign_claims(&signer, &claims)
            .map_err(|e| Failure::operation(e.to_string()))?;
        String::from_utf8(token).map_err(|e| Failure::operation(e.to_string()))
    }
}

impl Op for HttpAuth {
    fn common(&self) -> &Common {
        &self.common
    }

    fn expected_data(&self) -> &Value {
        &self.expected_data
    }

    fn expected_error(&self) -> Option<&str> {
        self.expected_error.as_deref()
    }
}

impl Action for HttpAuth {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for HttpAuth {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, Self::send);
    }
}

impl CliRun for HttpAuth {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, Self::send);
    }
}
