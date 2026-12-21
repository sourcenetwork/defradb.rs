use crate::actions::shared::Lens;
use crate::clients::{CliRun, HttpRun};
use crate::scenario::Text;
use crate::scenario::{Common, Failure, Op};
use crate::test_case::State;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use testo::prelude::*;

/// Patches the collection definitions, optionally with a lens that migrates the data, and optionally while a document is being added.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchCollection {
    pub patch: Text,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<Lens>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[serde(rename = "async")]
    pub r#async: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "document")]
    pub doc_map: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txn: Option<usize>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub expected_data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_error: Option<String>,
    #[serde(flatten)]
    pub common: Common,
}

impl Op for PatchCollection {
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
        if !self.r#async {
            return self.run_now(state);
        }
        self.spawn(state, |action, state| action.run_now(state))?;
        Ok(json!({}))
    }
}

/// Runs a patch on its own thread: in-process or over HTTP.
trait PatchValueFn: Fn(&PatchCollection, &State) -> crate::Result<Value> + Send + 'static {}

impl<CallbackImplementation> PatchValueFn for CallbackImplementation where
    CallbackImplementation: Fn(&PatchCollection, &State) -> crate::Result<Value> + Send + 'static
{
}

impl PatchCollection {
    /// Runs the patch on its own thread, leaving its result for the `Await`.
    /// Fails at once, as the sync patch would, on arguments no client supports,
    /// and while an earlier async patch has not been awaited.
    fn spawn<F>(&self, state: &State, run: F) -> crate::Result<()>
    where
        F: PatchValueFn,
    {
        self.check_arguments()?;
        let outcome = state.pending_patch.start()?;
        let action = self.clone();
        let child = state.clone();
        std::thread::spawn(move || {
            // A panic is the patch's result too, so `Await` reports its cause
            // instead of timing out.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(&action, &child).map_err(|e| e.to_string())
            }))
            .unwrap_or_else(|payload| {
                let cause = payload
                    .downcast_ref::<&str>()
                    .map(|message| (*message).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned());
                Err(format!(
                    "the async patch panicked: {}",
                    cause.as_deref().unwrap_or("non-string payload")
                ))
            });
            // The clone holds the node, and with it the store's directory lock:
            // dropped before the outcome shows, a finished patch holds neither.
            drop(child);
            let _ = outcome.set(result);
        });
        Ok(())
    }

    /// The patch, in-process, once the thread an `async` patch started runs it.
    fn run_now(&self, state: &State) -> crate::Result<Value> {
        self.check_arguments()?;
        let migration = self.lens.as_ref().map(Lens::to_wire);
        let (node, scope) = (
            state.node_on(self.common.node())?,
            state.scope_as(self.txn, self.common.identity_seed),
        );
        state
            .block_on(async {
                scope
                    .on(&node)
                    .patch_collection(self.patch.as_str(), migration.as_ref())
                    .await
            })
            .map(|()| json!({}))
            .map_err(|e| Failure::operation(e.to_string()))
    }

    /// The patch over HTTP, once the thread an `async` patch started runs it.
    fn run_http_now(&self, state: &State) -> crate::Result<Value> {
        self.check_arguments()?;
        let txn = state.txn_id(self.txn);
        let patch = self.patch.as_str().to_owned();
        let migration = self.lens.as_ref().map(Lens::to_wire);
        let in_txn = txn.is_some();
        state
            .http_as(
                self.common.node(),
                self.common.identity_seed,
                |client| async move {
                    client
                        .patch_collection(txn.as_deref(), &patch, migration.as_ref())
                        .await
                },
            )?
            .map_err(|e| Failure::operation(e.to_string()))?;
        if !in_txn {
            state.wait_for_indexes_built(self.common.node())?;
        }
        Ok(json!({}))
    }

    /// Fails on the arguments no client supports yet.
    fn check_arguments(&self) -> crate::Result<()> {
        self.common.client_identity(Self::name())?;
        let unsupported = [
            ("collection", self.collection.is_some()),
            ("document", self.doc_map.is_some()),
        ];
        match unsupported.iter().find(|(_, set)| *set) {
            Some((name, _)) => Err(Failure::unsupported(format!(
                "{} argument {name}",
                Self::name()
            ))),
            None => Ok(()),
        }
    }
}

impl PatchCollection {
    /// The patch as the node reads it: a Go node gets Go's spelling of the
    /// view settings, and fails on a setting Go has none for.
    fn patch_on(&self, state: &State) -> crate::Result<String> {
        let patch = self.patch.as_str();
        if !state.node(self.common.node())?.is_go() {
            return Ok(patch.to_owned());
        }
        crate::actions::shared::patch_for_go(patch)
            .map_err(|e| Failure::unsupported(format!("{} {e} on a Go node", Self::name())))
    }
}

impl Action for PatchCollection {
    type TState = State;

    fn execute(&self, state: &mut State) {
        crate::scenario::execute(self, state);
    }
}

impl HttpRun for PatchCollection {
    fn execute_http(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            action.check_arguments()?;
            let txn = state.txn_id(action.txn);
            let patch = action.patch_on(state)?;
            let migration = action.lens.as_ref().map(Lens::to_wire);
            let in_txn = txn.is_some();
            state
                .http_as(
                    action.common.node(),
                    action.common.identity_seed,
                    |client| async move {
                        client
                            .patch_collection(txn.as_deref(), &patch, migration.as_ref())
                            .await
                    },
                )?
                .map_err(|e| Failure::operation(e.to_string()))?;
            if !in_txn {
                state.wait_for_indexes_built(action.common.node())?;
            }
            action.spawn(state, Self::run_http_now)?;
            Ok(json!({}))
        });
    }
}

impl CliRun for PatchCollection {
    fn execute_cli(&self, state: &mut State) {
        crate::scenario::execute_with(self, state, |action, state| {
            action.check_arguments()?;
            if action.r#async {
                return Err(Failure::unsupported(format!(
                    "{} argument async",
                    Self::name()
                )));
            }
            let migration = action.lens.as_ref().map(|lens| lens.to_wire().to_string());
            let mut args = vec!["collection", "patch", action.patch.as_str()];
            args.extend(migration.as_deref());
            state
                .defra_client_as_harness(
                    action.common.node(),
                    action.txn,
                    action.common.identity_seed,
                    &args,
                )
                .map(|_| json!({}))
                .map_err(Failure::operation)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_type::ClientType;
    use crate::nodes::NodeSpec;
    use crate::scenario::FailureKind;
    use std::sync::Arc;

    /// A restart waits for a patch nobody has awaited yet: the thread's clone
    /// of the state holds the node, and with it the store's directory lock.
    #[test]
    fn a_restart_reopens_the_store_while_an_async_patch_is_unawaited() {
        let name = Common::default().node().to_owned();
        let mut state = State {
            client_type: Some(ClientType::InProcess),
            ..Default::default()
        };
        let spec = NodeSpec {
            dir: Some(Arc::new(tempfile::tempdir().unwrap())),
            ..Default::default()
        };
        state.start_node(&name, spec);
        let patched = name.clone();
        PatchCollection::default()
            .spawn(&state, move |_, child| {
                std::thread::sleep(std::time::Duration::from_millis(300));
                child.node_on(&patched).map(|_| json!({ "patched": true }))
            })
            .unwrap();

        state.restart_node(&name).unwrap();

        // The outcome stays readable for every `Await` that looks.
        for _ in 0..2 {
            let outcome = state.pending_patch.current().unwrap();
            assert_eq!(outcome.get(), Some(&Ok(json!({ "patched": true }))));
        }
    }

    /// An argument no client supports fails as unsupported, not as a patch
    /// error an `expectedError` could match, and starts no patch.
    #[test]
    fn an_async_patch_with_an_unsupported_argument_fails_as_unsupported() {
        let state = State::default();
        let action = PatchCollection {
            collection: Some("User".into()),
            r#async: true,
            ..Default::default()
        };
        let failure = action.spawn(&state, |_, _| Ok(json!({}))).unwrap_err();
        assert_eq!(failure.failure_kind(), FailureKind::Unsupported);
        assert!(state.pending_patch.current().is_none());
    }

    /// A second async patch is refused until the first is awaited, and the
    /// first one's result stays readable.
    #[test]
    fn a_second_async_patch_is_refused_until_the_first_is_awaited() {
        let state = State::default();
        let action = PatchCollection::default();
        action
            .spawn(&state, |_, _| {
                Err(Failure::operation("first failed".into()))
            })
            .unwrap();
        assert!(state.pending_patch.wait());

        let failure = action.spawn(&state, |_, _| Ok(json!({}))).unwrap_err();
        assert_eq!(failure.failure_kind(), FailureKind::Operation);
        let first = state.pending_patch.current().unwrap();
        assert_eq!(first.get(), Some(&Err("first failed".to_owned())));

        state.pending_patch.mark_awaited();
        action.spawn(&state, |_, _| Ok(json!({}))).unwrap();
    }

    /// A patch that panics leaves its panic message as its result, for `Await`.
    #[test]
    fn a_panicking_async_patch_leaves_its_panic_as_the_result() {
        let state = State::default();
        PatchCollection::default()
            .spawn(&state, |_, _| panic!("lens exploded"))
            .unwrap();
        assert!(state.pending_patch.wait());
        let outcome = state.pending_patch.current().unwrap();
        assert_eq!(
            outcome.get(),
            Some(&Err("the async patch panicked: lens exploded".to_owned()))
        );
    }
}
