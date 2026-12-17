//! Presents a hand-built `BLS_AUG_V1` identity token to the node and checks
//! that the node acts as that token's did:key.

use defra_node::QueryRequest;
use identity::Identity as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use testo::prelude::*;

use crate::client_type::ClientType;
use crate::node_scope::NodeScope;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;

const CREATE: &str = r#"mutation { add_Users(input: {name: "secret"}) { name } }"#;
const READ: &str = "query { Users { name } }";

/// Adds a document to `Users` as a `BLS_AUG_V1` bearer and reads it back, then
/// checks that a tampered token and one signed by a different key are refused.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlsBearer {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for BlsBearer {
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
        let node = self.common.node();
        let audience = audience(state, node)?;
        let owner = identity::testing::BlsKey::from_ikm(&[42; 32]);
        let other = identity::testing::BlsKey::from_ikm(&[7; 32]);
        let owner_claims = owner.claims(Some(&audience));
        let token = owner.sign(&owner_claims);
        let tampered = identity::testing::tamper(&token);
        let forged = other.sign(&owner_claims);

        graphql(state, node, &token, CREATE)?;
        let read = graphql(state, node, &token, READ)?;
        match state.client_type() {
            ClientType::InProcess => {
                handed_to_the_node(state, node, &tampered, "tampered")?;
                handed_to_the_node(state, node, &forged, "forged")?;
            }
            ClientType::RustHttp | ClientType::GoHttp => {
                refused(graphql(state, node, &tampered, READ), "tampered")?;
                refused(graphql(state, node, &forged, READ), "forged")?;
            }
            ClientType::Cli => {
                return Err(Failure::unsupported(
                    "the CLI mints EdDSA and ES256K tokens and cannot present a BLS12-381 bearer",
                ));
            }
        }
        Ok(read)
    }
}

impl Action for BlsBearer {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

fn audience(state: &State, node: &str) -> Result<String, Failure> {
    match state.client_type() {
        ClientType::Cli => Err(Failure::unsupported(
            "the CLI mints EdDSA and ES256K tokens and cannot present a BLS12-381 bearer",
        )),
        ClientType::InProcess => Ok("in-process".to_owned()),
        ClientType::RustHttp | ClientType::GoHttp => {
            let url = state.url_on(node)?;
            Ok(url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
                .unwrap_or(&url)
                .to_owned())
        }
    }
}

fn graphql(state: &State, node: &str, token: &str, request: &str) -> Result<Value, Failure> {
    match state.client_type() {
        ClientType::InProcess => in_process(state, node, token, request),
        ClientType::RustHttp | ClientType::GoHttp => http(state, node, token, request),
        ClientType::Cli => Err(Failure::unsupported(
            "the CLI mints EdDSA and ES256K tokens and cannot present a BLS12-381 bearer",
        )),
    }
}

/// The in-process call carries the token on [`NodeScope::bearer`] and acts as
/// the did:key `from_token` recovered from it.
fn in_process(state: &State, node: &str, token: &str, request: &str) -> Result<Value, Failure> {
    let parsed = identity::from_token(token.as_bytes())
        .map_err(|error| Failure::operation(error.to_string()))?;
    let did = parsed
        .did()
        .map_err(|error| Failure::operation(error.to_string()))?;
    present(state, node, Some(did), token, request)
}

/// A bad token has to fail `from_token`, the check the HTTP extractor runs,
/// and the same bytes have to be presented to the node. The embedded node does
/// not verify identity JWTs: [`NodeScope::bearer`] is a Vera credential, so the
/// request runs with no DID and must not return the document. Over HTTP the
/// node itself answers 403.
fn handed_to_the_node(state: &State, node: &str, token: &str, kind: &str) -> Result<(), Failure> {
    let decoded = identity::from_token(token.as_bytes());
    let presented = present(state, node, None, token, READ);
    if let Ok(value) = &presented {
        if shows_secret(value) {
            return Err(Failure::operation(format!(
                "a {kind} BLS token was accepted: {value}"
            )));
        }
    }
    match decoded {
        Err(error) if error.to_string().contains("token decoding failed") => Ok(()),
        Err(error) => Err(Failure::operation(format!(
            "a {kind} BLS token was refused for another reason: {error}"
        ))),
        Ok(_) => Err(Failure::operation(format!(
            "a {kind} BLS token was accepted by from_token"
        ))),
    }
}

fn present(
    state: &State,
    node: &str,
    did: Option<identity::Did>,
    token: &str,
    request: &str,
) -> Result<Value, Failure> {
    let scope = NodeScope {
        did,
        bearer: Some(token.to_owned()),
        signing: None,
        txn: None,
        origin: None,
        collection_version: None,
    };
    let node = state.node_on(node)?;
    let response = state.block_on(scope.on(&node).execute_request(QueryRequest::new(request)));
    match response.errors.first() {
        Some(error) => Err(Failure::operation(error.message.clone())),
        None => Ok(response.data.unwrap_or(Value::Null)),
    }
}

fn shows_secret(value: &Value) -> bool {
    value
        .get("Users")
        .and_then(Value::as_array)
        .is_some_and(|users| {
            users
                .iter()
                .any(|user| user.get("name").and_then(Value::as_str) == Some("secret"))
        })
}

fn http(state: &State, node: &str, token: &str, request: &str) -> Result<Value, Failure> {
    let request = request.to_owned();
    let response = state
        .http_bearer(node, token.to_owned(), |client| async move {
            client.graphql(&request, None, None, None).await
        })?
        .map_err(|error| Failure::operation(error.to_string()))?;
    match response.errors.first() {
        Some(error) => Err(Failure::operation(error.message.clone())),
        None => Ok(response.data.unwrap_or(Value::Null)),
    }
}

fn refused(result: Result<Value, Failure>, kind: &str) -> Result<(), Failure> {
    match result {
        Err(Failure::Operation(failure)) if failure.message.contains("invalid auth token") => {
            Ok(())
        }
        Err(failure) => Err(Failure::operation(format!(
            "a {kind} BLS token was refused for another reason: {failure}"
        ))),
        Ok(value) => Err(Failure::operation(format!(
            "a {kind} BLS token was accepted: {value}"
        ))),
    }
}
