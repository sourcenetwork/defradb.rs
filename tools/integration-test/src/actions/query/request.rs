use defra_node::QueryRequest;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::clients::{CliRun, HttpRun};
use crate::scenario::{Common, Failure, Op, Text};
use crate::test_case::State;
use testo::prelude::*;

/// Runs a GraphQL request and compares its `data` with `expected_data`
/// (unchecked when it is `null`). Errors the node reports in the response
/// count as the request's error, as in Go's suite.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    #[serde(rename = "query")]
    pub request: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variables: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_finite_floats: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_types: Option<Value>,
    /// The transaction to run it in, by the order it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    /// The collection version the request works through, when it names one
    /// (possibly inactive): its queries read that version's fields and are
    /// authorized as the collection's active version is
    /// (`defra.acp.bind_existing`). Only the in-process client can pin a
    /// version: Go's pinned path is its C bindings, and neither HTTP nor the
    /// CLI carries a version on a query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_version: Option<Text>,
    /// The client origin tag the request carries (the `x-defradb-origin`
    /// header over HTTP). Go has no such tag and ignores the header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_extensions: Value,
    /// The whole `extensions` object the error matching `expected_error`
    /// carries. Rust clients report write outcomes here.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_error_extensions: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    /// The `extensions.code` the error matching `expected_error` carries; see
    /// [`Op::expected_error_code`]. Go reports no code, so a case that sets it
    /// fails as unsupported against a Go node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error_code: Option<String>,
    /// The CLI's exit status for the failed request; see
    /// [`Op::expected_exit_code`]. Under the CLI the request's failure is
    /// then what `defra client query` printed to stderr.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_exit_code: Option<i32>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for Request {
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

    fn expected_error_code(&self) -> Option<&str> {
        self.expected_error_code.as_deref()
    }

    fn expected_error_extensions(&self) -> &Value {
        &self.expected_error_extensions
    }

    fn expected_exit_code(&self) -> Option<i32> {
        self.expected_exit_code
    }

    fn expected_extensions(&self) -> &Value {
        &self.expected_extensions
    }

    fn run(&self, state: &State) -> crate::Result<Value> {
        let identity = self.check_arguments(state)?;
        let node = state.node_on(self.common.node())?;
        let mut scope = self.scope(state, identity);
        scope.collection_version = self
            .collection_version
            .as_ref()
            .map(|version| version.as_str().to_owned());
        let response = state.block_on(scope.on(&node).execute_request(self.query_request()));
        let extensions = response
            .extensions
            .map(|extensions| serde_json::to_value(extensions).unwrap_or_default());
        self.typed(envelope(
            response.data,
            response.errors.iter().map(|e| {
                let extensions = e
                    .extensions
                    .as_ref()
                    .and_then(|extensions| serde_json::to_value(extensions).ok());
                (
                    e.message.as_str(),
                    self.checked_error_extensions(e.code(), extensions),
                )
            }),
            self.checked_extensions(extensions),
        ))
    }
}

impl Request {
    /// `envelope` when every `resultTypes` path holds a `float32Array`: an
    /// array of numbers that are each a 32-bit float, written as its exact
    /// value or as its shortest decimal (Go's and defradb.rs's Float32
    /// rendering). That is the most a JSON answer can show of Go's
    /// `[]float32` assignability check.
    fn typed(&self, envelope: Value) -> crate::Result<Value> {
        let Some(types) = self.result_types.as_ref().and_then(Value::as_object) else {
            return Ok(envelope);
        };
        for (pointer, kind) in types {
            if kind != "float32Array" {
                return Err(Failure::unsupported(format!("resultTypes type {kind}")));
            }
            let floats = envelope["data"]
                .pointer(pointer)
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items
                        .iter()
                        .all(|item| item.as_f64().is_some_and(is_float32))
                });
            if !floats {
                return Err(Failure::operation(format!(
                    "resultTypes: {pointer} is not a float32Array"
                )));
            }
        }
        Ok(envelope)
    }

    /// The scope the request runs in: a mutation signs with the acting
    /// identity's key where Go would sign with it ([`State::scope_on`]).
    fn scope(&self, state: &State, identity: Option<u64>) -> crate::node_scope::NodeScope {
        let query = self.request.as_str();
        let mutation = self
            .operation_name
            .as_deref()
            .and_then(|name| query::selected_operation_is_mutation(query, Some(name)))
            .unwrap_or_else(|| query.trim_start().starts_with("mutation"));
        let scope = if mutation {
            state.scope_on(self.common.node(), self.txn, identity, None)
        } else {
            state.scope_as(self.txn, identity)
        };
        scope.with_origin(self.origin.clone())
    }

    fn query_request(&self) -> QueryRequest {
        let request = QueryRequest::new(self.request.as_str());
        let request = match &self.variables {
            Some(variables) => request.with_variables(variables.clone()),
            None => request,
        };
        match &self.operation_name {
            Some(operation_name) => request.with_operation_name(operation_name),
            None => request,
        }
    }

    /// Why no client and no node can run this request, if one is: the
    /// `unsupported op` reason `check_arguments` gives first, and the one
    /// `TestCase::execute` reports before any setup runs.
    pub(crate) fn unsupported_everywhere(&self) -> Option<String> {
        let unsupported = [("nonFiniteFloats", self.non_finite_floats.is_some())];
        unsupported
            .iter()
            .find(|(_, set)| *set)
            .map(|(name, _)| format!("{} argument {name}", Self::name()))
    }

    /// Fails on the arguments no client supports yet.
    fn check_arguments(&self, state: &State) -> crate::Result<Option<u64>> {
        if let Some(reason) = self.unsupported_everywhere() {
            return Err(Failure::unsupported(reason));
        }
        let identity = self.common.acting_identity(Self::name(), state)?;
        if self.expected_error_code.is_some() && state.node(self.common.node())?.is_go() {
            return Err(Failure::unsupported(format!(
                "{} argument expectedErrorCode on a Go node: Go reports no error code",
                Self::name()
            )));
        }
        if !self.expected_error_extensions.is_null() && state.node(self.common.node())?.is_go() {
            return Err(Failure::unsupported(format!(
                "{} argument expectedErrorExtensions on a Go node: Go reports no write outcome",
                Self::name()
            )));
        }
        Ok(identity)
    }

    /// The response's `extensions`, kept only when the action checks them, as
    /// Go's suite compares warnings only when a test names some.
    fn checked_extensions(&self, extensions: Option<Value>) -> Option<Value> {
        match self.expected_extensions.is_null() {
            true => None,
            false => Some(extensions.unwrap_or_default()),
        }
    }

    fn checked_error_extensions(
        &self,
        code: Option<&str>,
        extensions: Option<Value>,
    ) -> Option<Value> {
        if self.expected_error_code.is_none() && self.expected_error_extensions.is_null() {
            return None;
        }
        let mut checked = match self.expected_error_extensions.is_null() {
            true => json!({}),
            false => extensions.unwrap_or_default(),
        };
        if self.expected_error_code.is_some() {
            checked["code"] = json!(code);
        }
        Some(checked)
    }

    /// The response `defra client query` printed, in the shape [`envelope`]
    /// gives it.
    fn printed(&self, response: Value) -> Value {
        let errors = response["errors"].as_array().into_iter().flatten();
        let errors = errors.map(|error| {
            let message = error["message"].as_str().unwrap_or_default();
            let code = error.pointer("/extensions/code").and_then(Value::as_str);
            (
                message,
                self.checked_error_extensions(code, error.get("extensions").cloned()),
            )
        });
        let extensions = response.get("extensions").cloned();
        envelope(
            response.get("data").cloned(),
            errors,
            self.checked_extensions(extensions),
        )
    }
}

/// Whether `value` is a 32-bit float, exactly or as its shortest decimal.
fn is_float32(value: f64) -> bool {
    let single = value as f32;
    f64::from(single) == value || single.to_string().parse::<f64>() == Ok(value)
}

/// A GraphQL response as the scenario compares it: its data, the message of
/// each error with its `extensions.code` when the action checks codes, and
/// its extensions when the action checks them.
fn envelope<'a, I>(data: Option<Value>, errors: I, extensions: Option<Value>) -> Value
where
    I: Iterator<Item = (&'a str, Option<Value>)>,
{
    let mut envelope = json!({"data": data.unwrap_or_default()});
    let errors: Vec<Value> = errors
        .map(|(message, extensions)| match extensions {
            Some(extensions) => json!({"message": message, "extensions": extensions}),
            None => json!({"message": message}),
        })
        .collect();
    if !errors.is_empty() {
        envelope["errors"] = Value::Array(errors);
    }
    if let Some(extensions) = extensions {
        envelope["extensions"] = extensions;
    }
    envelope
}

impl Action for Request {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for Request {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.check_arguments(state)?;
            if action.collection_version.is_some() {
                return Err(Failure::unsupported(format!(
                    "{} argument collectionVersion over HTTP: no client can pin a version on a query",
                    Self::name()
                )));
            }
            let request = action.request.as_str().to_owned();
            let variables = action.variables.clone();
            let operation_name = action.operation_name.clone();
            let txn = state.txn_id(action.txn);
            let origin = action.origin.clone();
            state
                .http_as(action.common.node(), identity, |client| async move {
                    client
                        .with_origin(origin)
                        .graphql(&request, variables, operation_name, txn)
                        .await
                })?
                .map(|response| {
                    envelope(
                        response.data,
                        response.errors.iter().map(|e| {
                            let code = e.extensions.as_ref().map(|x| x.code.as_str());
                            let extensions = e
                                .extensions
                                .as_ref()
                                .and_then(|extensions| serde_json::to_value(extensions).ok());
                            (
                                e.message.as_str(),
                                action.checked_error_extensions(code, extensions),
                            )
                        }),
                        action.checked_extensions(response.extensions),
                    )
                })
                .map_err(|e| Failure::coded(e.to_string(), e.code()))
                .and_then(|envelope| action.typed(envelope))
        });
    }
}

impl CliRun for Request {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            let identity = action.check_arguments(state)?;
            if action.collection_version.is_some() {
                return Err(Failure::unsupported(format!(
                    "{} argument collectionVersion over the CLI: no client can pin a version on a query",
                    Self::name()
                )));
            }
            if action.origin.is_some() {
                return Err(Failure::unsupported(format!(
                    "{} argument origin over the CLI",
                    Self::name()
                )));
            }
            let variables = action.variables.as_ref().map(Value::to_string);
            let mut args = vec!["query", action.request.as_str()];
            if let Some(operation_name) = &action.operation_name {
                args.extend(["--operation", operation_name.as_str()]);
            }
            if let Some(variables) = &variables {
                args.extend(["--variables", variables.as_str()]);
            }
            // An expected exit status is the run's: its failure is what it
            // printed to stderr, with that status.
            if action.expected_exit_code.is_some() {
                return state
                    .defra_client_status_as(action.common.node(), action.txn, identity, &args)
                    .and_then(|response| action.typed(action.printed(response)));
            }
            state
                .defra_query_as(action.common.node(), action.txn, identity, &args)
                .map(|response| action.printed(response))
                .and_then(|envelope| action.typed(envelope))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::is_float32;

    #[test]
    fn float32_exact_or_shortest() {
        assert!(is_float32(0.1));
        assert!(is_float32(f64::from(0.1_f32)));
        assert!(is_float32(-3.0));
        assert!(!is_float32(0.123_456_789_012_345));
        assert!(!is_float32(1e300));
    }
}
