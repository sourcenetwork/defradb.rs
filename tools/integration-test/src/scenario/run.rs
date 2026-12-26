use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::common::{Common, Eventually};
use super::matcher::{match_expected, Options};
use super::op::{Failure, FailureKind, Op};
use super::pointer::{pointer, resolve};
use crate::client_type::ClientType;
use crate::test_case::State;

const RETRIES: usize = 5;
const RETRY_PAUSE: Duration = Duration::from_millis(100);
const EVENTUALLY_TIMEOUT: Duration = Duration::from_secs(20);
const EVENTUALLY_INTERVAL: Duration = Duration::from_millis(100);

fn graphql_messages(value: &Value) -> impl Iterator<Item = &str> {
    value
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|error| error.get("message").and_then(Value::as_str))
}

fn graphql_errors(value: &Value) -> Vec<&str> {
    graphql_messages(value).collect()
}

/// Whether the error containing `wanted` carries `code`: the failure's own
/// code, or a GraphQL error's `extensions.code`.
fn carries_code<A>(outcome: &crate::Result<Value>, wanted: &str, code: &str) -> bool
where
    A: Op,
{
    let value = match outcome {
        Err(failure) => {
            return failure.code() == Some(code) && failure.to_string().contains(wanted)
        }
        Ok(value) => value,
    };
    A::GRAPHQL
        && value
            .get("errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|error| {
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .is_some_and(|message| message.contains(wanted))
            })
            .any(|error| error.pointer("/extensions/code").and_then(Value::as_str) == Some(code))
}

/// Check the whole `extensions` object of the first GraphQL error whose
/// message contains `wanted`.
fn carries_error_extensions<A>(
    outcome: &crate::Result<Value>,
    wanted: &str,
    expected: &Value,
) -> Result<(), String>
where
    A: Op,
{
    let actual = match outcome {
        Ok(value) if A::GRAPHQL => value
            .get("errors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|error| {
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .is_some_and(|message| message.contains(wanted))
            })
            .and_then(|error| error.get("extensions"))
            .cloned()
            .unwrap_or_else(|| json!({})),
        _ => {
            return Err(format!(
                "expected a GraphQL error; got {}",
                describe(outcome)
            ))
        }
    };
    match actual == *expected {
        true => Ok(()),
        false => Err(format!(
            "expected error extensions {}; got {}",
            clipped(expected),
            clipped(&actual)
        )),
    }
}

/// The `extensions.code` of the response's first GraphQL error, when it has one.
fn first_code(value: &Value) -> Option<&str> {
    value
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|errors| errors.first())
        .and_then(|error| error.pointer("/extensions/code"))
        .and_then(Value::as_str)
}

/// Runs `call` again while it loses a transaction conflict. A response
/// with GraphQL errors becomes the failure of its first error, carrying that
/// error's code, unless `keeps_errors` asks for the response itself, as an
/// action that checks an error's `extensions.code` does.
fn with_retry<F>(call: F, keeps_errors: bool) -> crate::Result<Value>
where
    F: WithRetryCallback,
{
    for attempt in 0..RETRIES {
        let outcome = call();
        let first_error = outcome
            .as_ref()
            .ok()
            .and_then(|value| graphql_messages(value).next());
        let kind = match &outcome {
            Ok(_) => first_error.map(super::error::operation_kind),
            Err(failure) => Some(failure.failure_kind()),
        };
        if kind != Some(FailureKind::TransactionConflict) || attempt + 1 == RETRIES {
            if let (false, Some(message), Ok(value)) = (keeps_errors, first_error, &outcome) {
                return Err(Failure::coded(message.to_owned(), first_code(value)));
            }
            return outcome;
        }
        std::thread::sleep(RETRY_PAUSE);
    }
    unreachable!("the last attempt returns")
}

fn expectation<A>(action: &A) -> Option<Value>
where
    A: Op,
{
    let data = action.expected_data();
    if data.is_null() {
        return None;
    }
    let envelope = action.common().envelope;
    if !A::GRAPHQL || envelope {
        return Some(data.clone());
    }
    let mut expected = json!({"data": data});
    let extensions = action.expected_extensions();
    if !extensions.is_null() {
        expected["extensions"] = extensions.clone();
    }
    Some(expected)
}

fn poll_until<A, R>(
    state: &State,
    action: &A,
    expected: &Value,
    timing: &Eventually,
    call: &R,
) -> crate::Result<Value>
where
    A: Op,
    R: PollUntilCallback<A>,
{
    let common = action.common();
    let timeout = timing
        .timeout_millis
        .map_or(EVENTUALLY_TIMEOUT, Duration::from_millis);
    let interval = timing
        .interval_millis
        .map_or(EVENTUALLY_INTERVAL, Duration::from_millis);
    let deadline = Instant::now() + timeout;
    loop {
        let outcome = call(action, state);
        let reason = match &outcome {
            Err(failure) if failure.failure_kind() == FailureKind::Unsupported => return outcome,
            Err(failure) => failure.to_string(),
            Ok(value) if !graphql_errors(value).is_empty() => {
                format!("GraphQL errors: {:?}", graphql_errors(value))
            }
            Ok(value) => {
                let mut candidate = state.bindings.clone();
                let options = options(common);
                match match_expected(expected, value, options, &mut candidate) {
                    Ok(true) => return outcome,
                    Ok(false) => mismatch(expected, value),
                    Err(e) => return Err(Failure::operation(e.to_string())),
                }
            }
        };
        if Instant::now() > deadline {
            return Err(Failure::operation(format!(
                "query did not pass within {timeout:?}: {reason}"
            )));
        }
        std::thread::sleep(interval);
    }
}

fn options(common: &Common) -> Options<'_> {
    Options {
        unordered: &common.unordered,
        unordered_documents: &common.unordered_documents,
    }
}

fn match_envelope(
    state: &mut State,
    common: &Common,
    envelope: &Value,
    expected: Option<&Value>,
) -> Result<(), String> {
    let Some(expected) = expected else {
        return Ok(());
    };
    match match_expected(expected, envelope, options(common), &mut state.bindings) {
        Ok(true) => Ok(()),
        Ok(false) => Err(mismatch(expected, envelope)),
        Err(e) => Err(e.to_string()),
    }
}

fn run<A, R, M>(original: &A, state: &mut State, call: &R, call_mut: M) -> Result<(), String>
where
    A: Op,
    R: PollUntilCallback<A>,
    M: RunCallback<A>,
{
    let args = serde_json::to_value(original).map_err(|e| e.to_string())?;
    let args = resolve(&args, &state.captures).map_err(|e| e.to_string())?;
    let action = serde_json::from_value::<A>(args)
        .map_err(|e| e.to_string())?
        .resolved();
    let common = action.common();
    let expected = expectation(&action);
    let outcome = match (&common.eventually, &expected) {
        (Some(timing), Some(expected)) => poll_until(state, &action, expected, timing, call),
        _ if common.retry => {
            let keeps_errors = action.expected_error_code().is_some()
                || !action.expected_error_extensions().is_null();
            with_retry(|| call(&action, state), keeps_errors)
        }
        _ => call_mut(&action, state),
    };
    if let Err(failure) = &outcome {
        if failure.failure_kind() == FailureKind::Unsupported {
            return Err(format!("unsupported op: {failure}"));
        }
    }
    if common.envelope
        && (action.expected_error_code().is_some() || !action.expected_error_extensions().is_null())
    {
        return Err(
            "an expected error code or extensions cannot be checked through an envelope".to_owned(),
        );
    }
    if common.envelope
        && (action.expected_commit_outcome().is_some() || action.expected_exit_code().is_some())
    {
        return Err(
            "an expected commit outcome or exit status cannot be checked through an envelope"
                .to_owned(),
        );
    }
    if common.envelope {
        let envelope = match outcome {
            Ok(value) => json!({"result": value, "error": ""}),
            Err(failure) => json!({"result": null, "error": failure.to_string()}),
        };
        return match_envelope(state, common, &envelope, expected.as_ref());
    }
    if let Err(failure @ Failure::Contradicted(_)) = &outcome {
        return Err(failure.to_string());
    }
    if let Some(code) = action.expected_error_code() {
        let Some(wanted) = action.expected_error() else {
            return Err(format!(
                "expected error code {code:?} names no expected error"
            ));
        };
        if reports_codes(state.client_type()) && !carries_code::<A>(&outcome, wanted, code) {
            return Err(format!(
                "expected error containing {wanted:?} with code {code:?}; got {}",
                describe(&outcome)
            ));
        }
    }
    let expected_error_extensions = action.expected_error_extensions();
    if !expected_error_extensions.is_null() {
        let Some(wanted) = action.expected_error() else {
            return Err("expected error extensions name no expected error".to_owned());
        };
        carries_error_extensions::<A>(&outcome, wanted, expected_error_extensions)?;
    }
    let expects_error = action.expected_error().is_some()
        || action.expected_error_code().is_some()
        || !expected_error_extensions.is_null();
    if let Some(wanted) = action.expected_error() {
        let matched = match &outcome {
            Err(failure) => failure.to_string().contains(wanted),
            Ok(value) => A::GRAPHQL && graphql_errors(value).iter().any(|m| m.contains(wanted)),
        };
        if !matched {
            return Err(format!(
                "expected error containing {wanted:?}; got {}",
                describe(&outcome)
            ));
        }
    } else if action.expected_error_code().is_some() {
        let errored = match &outcome {
            Err(_) => true,
            Ok(value) => A::GRAPHQL && !graphql_errors(value).is_empty(),
        };
        if !errored {
            return Err(format!("expected an error; got {}", describe(&outcome)));
        }
    }
    if expects_error {
        return match_failure_class(&action, state.client_type(), &outcome);
    }
    if action.expected_commit_outcome().is_some() || action.expected_exit_code().is_some() {
        return Err(format!(
            "an expected commit outcome or exit status needs an expected error; got {}",
            describe(&outcome)
        ));
    }
    let actual = outcome.map_err(|failure| failure.to_string())?;
    if A::GRAPHQL && !graphql_errors(&actual).is_empty() {
        return Err(format!("GraphQL errors: {:?}", graphql_errors(&actual)));
    }
    if let Some(expected) = &expected {
        let matched = match_expected(expected, &actual, options(common), &mut state.bindings)
            .map_err(|e| e.to_string())?;
        if !matched {
            return Err(mismatch(expected, &actual));
        }
    }
    for (name, path) in &common.capture {
        if state.captures.contains_key(name) {
            return Err(format!("duplicate capture: {name}"));
        }
        let value = pointer(&actual, path).map_err(|e| e.to_string())?.clone();
        state.captures.insert(name.clone(), value);
    }
    Ok(())
}

/// The clients whose errors carry a stable code. cli prints the server's
/// text as Go's CLI does, and a Go node reports no code.
fn reports_codes(client: ClientType) -> bool {
    matches!(client, ClientType::InProcess | ClientType::RustHttp)
}

/// The failure's commit outcome and, under the CLI, its exit status, against
/// what the action expects. Under the CLI a run with no exit status (killed
/// by a signal, or never started) fails an expected one; a client that
/// reports no exit status (in-process, HTTP) is not checked for one.
fn match_failure_class<A>(
    action: &A,
    client: ClientType,
    outcome: &crate::Result<Value>,
) -> Result<(), String>
where
    A: Op,
{
    let failure = outcome.as_ref().err();
    if let Some(wanted) = action.expected_commit_outcome() {
        let got = failure.and_then(Failure::outcome);
        if got != Some(wanted) {
            return Err(format!(
                "expected commit outcome {wanted:?}; got {got:?} with {}",
                describe(outcome)
            ));
        }
    }
    let Some(wanted) = action.expected_exit_code() else {
        return Ok(());
    };
    if client != ClientType::Cli {
        return Ok(());
    }
    let got = failure.and_then(Failure::exit_code);
    if got != Some(wanted) {
        return Err(format!(
            "expected exit status {wanted}; got {got:?} with {}",
            describe(outcome)
        ));
    }
    Ok(())
}

fn describe(outcome: &crate::Result<Value>) -> String {
    match outcome {
        Ok(value) => format!("response {value}"),
        Err(failure) => match failure.code() {
            Some(code) => format!("error {:?} with code {code:?}", failure.to_string()),
            None => format!("error {:?}", failure.to_string()),
        },
    }
}

/// Runs an action in-process, with its own [`Op::run`] and [`Op::run_mut`].
pub fn execute<A>(action: &A, state: &mut State)
where
    A: Op,
{
    report(action, run(action, state, &A::run, A::run_mut));
}

/// Runs an action with `call`, one client's body for it: resolves the
/// captures it names, calls it with its retry or polling, and checks the
/// result against what the action expects.
pub fn execute_with<A, R>(action: &A, state: &mut State, call: R)
where
    A: Op,
    R: PollUntilCallback<A>,
{
    let call_mut = |action: &A, state: &mut State| call(action, state);
    report(action, run(action, state, &call, call_mut));
}

pub(crate) fn execute_mut<A, M>(action: &A, state: &mut State, call_mut: M)
where
    A: Op,
    M: RunCallback<A>,
{
    report(action, run(action, state, &A::run, call_mut));
}

fn report<A>(action: &A, outcome: Result<(), String>)
where
    A: Op,
{
    if let Err(message) = outcome {
        let args = serde_json::to_string(action).unwrap_or_default();
        let args: String = args.chars().take(300).collect();
        panic!("{message}\n  action: {} {args}", A::name());
    }
}

/// The most of each side a mismatch prints; a whole introspection result runs
/// to hundreds of kilobytes, and matchers report their own detail.
const SHOWN_BYTES: usize = 4096;

fn mismatch(expected: &Value, got: &Value) -> String {
    format!("expected {}; got {}", clipped(expected), clipped(got))
}

fn clipped(value: &Value) -> String {
    let text = value.to_string();
    match text.char_indices().nth(SHOWN_BYTES) {
        Some((end, _)) => format!("{}… ({} bytes)", &text[..end], text.len()),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn coded(message: &str) -> Value {
        json!({"data": null, "errors": [{"message": message, "extensions": {"code": "CODE"}}]})
    }

    #[test]
    fn a_retried_error_keeps_its_code_when_the_action_checks_one() {
        let outcome = with_retry(|| Ok(coded("refused")), true);
        assert!(carries_code::<crate::actions::Request>(
            &outcome, "refused", "CODE"
        ));
    }

    #[test]
    fn a_retried_error_becomes_a_failure_when_the_action_checks_no_code() {
        let outcome = with_retry(|| Ok(coded("refused")), false);
        assert!(matches!(outcome, Err(f) if f.to_string() == "refused"));
    }

    #[test]
    fn a_conflict_runs_again_and_the_response_after_it_keeps_its_code() {
        let calls = Cell::new(0);
        let outcome = with_retry(
            || {
                calls.set(calls.get() + 1);
                match calls.get() {
                    1 => Ok(coded("transaction conflict")),
                    _ => Ok(coded("refused")),
                }
            },
            true,
        );
        assert_eq!(calls.get(), 2);
        assert!(carries_code::<crate::actions::Request>(
            &outcome, "refused", "CODE"
        ));
    }

    #[test]
    fn an_error_extension_is_compared_as_a_whole_object() {
        let outcome = Ok(coded("refused"));
        assert!(carries_error_extensions::<crate::actions::Request>(
            &outcome,
            "refused",
            &json!({"code": "OTHER"})
        )
        .is_err());
        assert!(carries_error_extensions::<crate::actions::Request>(
            &outcome,
            "refused",
            &json!({"code": "CODE"})
        )
        .is_ok());
    }

    /// An envelope keeps only the failure's text, so an action that also
    /// expects a commit outcome or an exit status is refused instead of
    /// passing on the text alone.
    #[test]
    fn an_envelope_refuses_a_commit_outcome_or_exit_status() {
        let failed = |_: &crate::actions::TxnCommit, _: &State| -> crate::Result<Value> {
            Err(Failure::operation("boom".to_owned())
                .with_outcome(Some(defra_core::CommitOutcome::Indeterminate)))
        };
        let commit = crate::actions::TxnCommit {
            expected_data: json!({"result": null, "error": "boom"}),
            common: Common {
                envelope: true,
                ..Common::default()
            },
            ..Default::default()
        };
        let mut state = State::default();
        let failed_mut = |a: &crate::actions::TxnCommit, s: &mut State| failed(a, s);
        assert!(run(&commit, &mut state, &failed, failed_mut).is_ok());
        for action in [
            crate::actions::TxnCommit {
                expected_commit_outcome: Some("aborted".to_owned()),
                ..commit.clone()
            },
            crate::actions::TxnCommit {
                expected_exit_code: Some(3),
                ..commit.clone()
            },
        ] {
            let error = run(&action, &mut state, &failed, failed_mut).unwrap_err();
            assert!(error.contains("through an envelope"), "{error}");
        }
    }

    /// Under the CLI an expected exit status needs one: a run killed by a
    /// signal records none, and fails as a wrong status does. A client that
    /// reports no exit status is not checked for one.
    #[test]
    fn an_expected_exit_status_needs_one_under_the_cli() {
        let commit = crate::actions::TxnCommit {
            expected_error: Some(String::new()),
            expected_exit_code: Some(3),
            ..Default::default()
        };
        let cli = |status: Option<i32>| -> crate::Result<Value> {
            Err(Failure::cli(crate::clients::CliFailure {
                stderr: "boom".to_owned(),
                status,
            }))
        };
        assert!(match_failure_class(&commit, ClientType::Cli, &cli(None)).is_err());
        assert!(match_failure_class(&commit, ClientType::Cli, &cli(Some(1))).is_err());
        assert!(match_failure_class(&commit, ClientType::Cli, &cli(Some(3))).is_ok());
        let http = Err(Failure::operation("boom".to_owned()));
        assert!(match_failure_class(&commit, ClientType::RustHttp, &http).is_ok());
    }
}

trait WithRetryCallback: Fn() -> crate::Result<Value> {}

impl<CallbackImplementation> WithRetryCallback for CallbackImplementation where
    CallbackImplementation: Fn() -> crate::Result<Value> + ?Sized
{
}

pub trait PollUntilCallback<A>: Fn(&A, &State) -> crate::Result<Value>
where
    A: Op,
{
}

impl<CallbackImplementation, A> PollUntilCallback<A> for CallbackImplementation
where
    A: Op,
    CallbackImplementation: Fn(&A, &State) -> crate::Result<Value> + ?Sized,
{
}

pub(crate) trait RunCallback<A>: FnOnce(&A, &mut State) -> crate::Result<Value>
where
    A: Op,
{
}

impl<CallbackImplementation, A> RunCallback<A> for CallbackImplementation
where
    A: Op,
    CallbackImplementation: FnOnce(&A, &mut State) -> crate::Result<Value>,
{
}

#[cfg(test)]
mod error_boundary_tests {
    use std::cell::Cell;

    use super::{with_retry, Failure, FailureKind, RETRIES};

    #[test]
    fn graphql_conflicts_keep_the_retry_count_and_failure_kind() {
        let attempts = Cell::new(0);
        let error = with_retry(
            || {
                attempts.set(attempts.get() + 1);
                Ok(serde_json::json!({"errors": [{"message": "transaction conflict: fixture"}]}))
            },
            false,
        )
        .unwrap_err();
        assert_eq!(attempts.get(), RETRIES);
        assert_eq!(error.failure_kind(), FailureKind::TransactionConflict);
        assert_eq!(error.to_string(), "transaction conflict: fixture");
        assert!(std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<super::super::error::OperationFailure>())
            .is_some());
    }

    #[test]
    fn unsupported_operations_are_not_retried() {
        let attempts = Cell::new(0);
        let error = with_retry(
            || {
                attempts.set(attempts.get() + 1);
                Err(Failure::unsupported("fixture"))
            },
            false,
        )
        .unwrap_err();
        assert_eq!(attempts.get(), 1);
        assert_eq!(error.failure_kind(), FailureKind::Unsupported);
        assert_eq!(error.to_string(), "fixture");
    }

    #[test]
    fn ordinary_io_failure_keeps_its_typed_cause_without_retry() {
        let attempts = Cell::new(0);
        let error = with_retry(
            || {
                attempts.set(attempts.get() + 1);
                Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "fixture").into())
            },
            false,
        )
        .unwrap_err();
        assert_eq!(attempts.get(), 1);
        assert_eq!(error.failure_kind(), FailureKind::Operation);
        match error {
            crate::Error::Io(source) => {
                assert_eq!(source.kind(), std::io::ErrorKind::ConnectionReset);
                assert_eq!(source.to_string(), "fixture");
            }
            error => panic!("expected the typed I/O cause, got {error:?}"),
        }
    }
}
