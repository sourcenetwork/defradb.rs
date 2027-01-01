//! Shared request/response types for HTTP client

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

/// GraphQL request body
#[derive(Debug, Serialize)]
pub struct GraphQLRequest {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variables: Option<JsonValue>,
    #[serde(rename = "operationName", skip_serializing_if = "Option::is_none")]
    pub operation_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub txn_id: Option<String>,
}

/// GraphQL response from server
#[derive(Debug, Deserialize)]
#[serde(try_from = "QueryEnvelope")]
pub struct GraphQLResponse {
    pub data: Option<JsonValue>,
    pub errors: Vec<GraphQLError>,
    /// Extra information about a request that worked, such as warnings.
    pub extensions: Option<JsonValue>,
    /// Whether the request may commit: a mutation sent outside a
    /// transaction. Set by the client that sent it; only then do its
    /// errors carry a commit outcome.
    pub commits: bool,
}

#[derive(Deserialize)]
struct QueryEnvelope {
    #[serde(default, deserialize_with = "present_data")]
    data: Option<JsonValue>,
    #[serde(default)]
    errors: Vec<GraphQLError>,
    extensions: Option<JsonValue>,
}

// The field's default handles absence. A supplied null is still a result.
fn present_data<'de, D>(deserializer: D) -> Result<Option<JsonValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    JsonValue::deserialize(deserializer).map(Some)
}

impl TryFrom<QueryEnvelope> for GraphQLResponse {
    type Error = &'static str;

    fn try_from(reply: QueryEnvelope) -> Result<Self, Self::Error> {
        if reply.data.is_none() && reply.errors.is_empty() {
            return Err("GraphQL response must contain data or at least one error");
        }
        Ok(Self {
            data: reply.data.filter(|value| !value.is_null()),
            errors: reply.errors,
            extensions: reply.extensions,
            commits: false,
        })
    }
}

/// GraphQL error: its message, and the server's extensions when it sent
/// some. Go's client prints the message only; the printed `extensions` are
/// ours.
#[derive(Debug, Deserialize, Serialize)]
pub struct GraphQLError {
    pub message: String,
    /// The server's machine-readable error code, which Go's error mapping reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<GraphQLErrorExtensions>,
}

/// GraphQL error extensions: the server's own, so every field it sends is kept.
pub type GraphQLErrorExtensions = query::executor::QueryResponseErrorExtensions;

/// Transaction begin response with the opaque ID later routes carry.
#[derive(Debug, Deserialize)]
pub struct TxBeginResponse {
    pub id: u64,
}

/// Server error response
#[derive(Debug, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
    /// The refusal's stable code, which only a Rust node sends.
    #[serde(default)]
    pub code: Option<String>,
    /// Whether a write was applied: `aborted` or `indeterminate`.
    #[serde(default)]
    pub outcome: Option<query::txn::WriteOutcome>,
}

impl ErrorResponse {
    /// The client error for this body: [`crate::error::Error::Server`] when it
    /// carries only text, [`crate::error::Error::Reply`] when it carries a code
    /// or an outcome.
    pub fn into_error(self) -> crate::error::Error {
        reply_error(self.error, self.code, self.outcome)
    }
}

/// [`crate::error::Error::Server`] for bare text, `Reply` with the code and the
/// commit outcome otherwise.
pub fn reply_error(
    message: String,
    code: Option<String>,
    outcome: Option<query::txn::WriteOutcome>,
) -> crate::error::Error {
    let outcome = outcome.and_then(query::txn::WriteOutcome::to_commit_outcome);
    match (code, outcome) {
        (None, None) => crate::error::Error::Server(message),
        (code, outcome) => crate::error::Error::Reply {
            message,
            code,
            outcome,
        },
    }
}

impl GraphQLResponse {
    /// Check if the response has errors
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// Format errors as a string
    pub fn error_message(&self) -> String {
        self.errors
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// The client error for this response's errors, `None` when it has
    /// none: their messages joined, with the commit outcome their
    /// `extensions.outcome` carries when the request may commit. One error
    /// that may have landed makes the commit unknown, so `indeterminate`
    /// wins over `aborted` (`defra.txn.commit_outcome.cli_exit`).
    pub fn error(&self) -> Option<crate::error::Error> {
        if self.errors.is_empty() {
            return None;
        }
        let outcome = match self.commits {
            false => None,
            true => self
                .errors
                .iter()
                .filter_map(|error| error.extensions.as_ref()?.outcome)
                .filter(|outcome| outcome.to_commit_outcome().is_some())
                .reduce(|kept, next| match next {
                    query::txn::WriteOutcome::Indeterminate => next,
                    _ => kept,
                }),
        };
        Some(reply_error(self.error_message(), None, outcome))
    }
}
