//! Holds one matching collection action after its start record commits.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use defra_core::{Action, ActionStatus};
use defra_node::{ActionStartGate, ActionStartWait};
use regolith::sync::{Atom, Event};
use serde_json::Value;
use tempfile::TempDir;

use crate::actions::shared::ExpectedAction;
use crate::scenario::Failure;

pub trait ListActionsRead: FnOnce() -> Result<Value, Failure> {}

impl<F> ListActionsRead for F where F: FnOnce() -> Result<Value, Failure> {}

const ENTER_LIMIT: Duration = Duration::from_secs(10);
const HOLD_LIMIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct TestActionGate {
    active: Atom<Option<Arc<HeldAction>>>,
    go_dir: Option<TempDir>,
}

struct HeldAction {
    expected: ExpectedAction,
    entered: Event,
    released: Event,
    outcome: AtomicU8,
}

#[repr(u8)]
enum HoldOutcome {
    Waiting,
    Released,
    Expired,
}

impl HeldAction {
    fn end_hold(&self, outcome: HoldOutcome) {
        let _ = self.outcome.compare_exchange(
            HoldOutcome::Waiting as u8,
            outcome as u8,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}

impl TestActionGate {
    pub fn for_go() -> std::io::Result<Self> {
        Ok(Self {
            go_dir: Some(tempfile::tempdir()?),
            ..Self::default()
        })
    }

    pub fn go_dir(&self) -> Option<&Path> {
        self.go_dir.as_ref().map(TempDir::path)
    }

    fn go_file(&self, name: &str) -> Option<PathBuf> {
        self.go_dir().map(|path| path.join(name))
    }

    pub fn arm(&self, expected: &ExpectedAction) -> Result<(), Failure> {
        if expected.status != u64::from(ActionStatus::IN_PROGRESS.value()) {
            return Err(Failure::operation(
                "the action gate requires Status: 1".into(),
            ));
        }
        if self.active.load_clone().is_some() {
            return Err(Failure::operation(
                "the action gate is already armed".into(),
            ));
        }
        if let Some(path) = self.go_file("expired") {
            remove(&path)?;
        }
        if let Some(path) = self.go_file("armed") {
            std::fs::write(
                path,
                format!("{} {}", expected.action, expected.collection_id),
            )
            .map_err(io_failure)?;
        }
        self.active.store(Some(Arc::new(HeldAction {
            expected: expected.clone(),
            entered: Event::new(),
            released: Event::new(),
            outcome: AtomicU8::new(HoldOutcome::Waiting as u8),
        })));
        Ok(())
    }

    pub fn list<F>(&self, require_gate: bool, read: F) -> Result<Value, Failure>
    where
        F: ListActionsRead,
    {
        let Some(held) = self.active.load_clone() else {
            if require_gate {
                return Err(Failure::operation("the action gate was not armed".into()));
            }
            return read();
        };
        let release = Release { gate: self, held };
        self.wait_entered(&release.held)?;
        // The guard now owns the wait. A second list during the hold must
        // read the live records without opening the first listing's gate.
        self.active.store(None);
        let answer = read();
        release.open()?;
        if self.expired(&release.held)? {
            return Err(Failure::operation(
                "the action gate expired while listing".into(),
            ));
        }
        let answer = answer?;
        if !release.held.expected.listed_in(&answer["actions"]) {
            return Err(Failure::operation(format!(
                "expected gated action {:?}; listed {answer}",
                release.held.expected
            )));
        }
        Ok(answer)
    }

    fn expired(&self, held: &HeldAction) -> Result<bool, Failure> {
        if let Some(path) = self.go_file("expired") {
            return path.try_exists().map_err(io_failure);
        }
        Ok(held.outcome.load(Ordering::Relaxed) == HoldOutcome::Expired as u8)
    }

    fn wait_entered(&self, held: &HeldAction) -> Result<(), Failure> {
        if let Some(entered) = self.go_file("entered") {
            let deadline = Instant::now() + ENTER_LIMIT;
            while Instant::now() < deadline {
                if entered.try_exists().map_err(io_failure)? {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        } else if workers::block_on_timeout(held.entered.wait(), ENTER_LIMIT).is_ok() {
            return Ok(());
        }
        Err(Failure::operation(format!(
            "action {:?} did not reach the gate within {ENTER_LIMIT:?}",
            held.expected
        )))
    }
}

impl ActionStartGate for TestActionGate {
    fn enter<'gate>(
        &'gate self,
        collection_id: &'gate str,
        action: Action,
    ) -> ActionStartWait<'gate> {
        Box::pin(async move {
            let Some(held) = self.active.load_clone() else {
                return;
            };
            if held.expected.collection_id != collection_id
                || held.expected.action != u64::from(action.value())
            {
                return;
            }
            held.entered.set();
            if workers::timeout(HOLD_LIMIT, held.released.wait())
                .await
                .is_err()
            {
                held.end_hold(HoldOutcome::Expired);
            }
        })
    }
}

struct Release<'gate> {
    gate: &'gate TestActionGate,
    held: Arc<HeldAction>,
}

impl Release<'_> {
    fn open(&self) -> Result<(), Failure> {
        if self.held.released.is_set() {
            return Ok(());
        }
        if let Some(path) = self.gate.go_file("entered") {
            remove(&path)?;
        }
        if let Some(path) = self.gate.go_file("armed") {
            remove(&path)?;
        }
        self.held.end_hold(HoldOutcome::Released);
        self.held.released.set();
        self.gate.active.store(None);
        Ok(())
    }
}

impl Drop for Release<'_> {
    fn drop(&mut self) {
        let _ = self.open();
    }
}

fn remove(path: &Path) -> Result<(), Failure> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_failure(error)),
    }
}

fn io_failure(error: std::io::Error) -> Failure {
    Failure::operation(format!("action gate files: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expiry_fails_a_listing_that_captured_the_running_action() {
        let gate = TestActionGate::default();
        gate.arm(&ExpectedAction {
            collection_id: "users".into(),
            action: 1,
            status: 1,
        })
        .unwrap();
        let held = gate.active.load_clone().unwrap();
        held.entered.set();

        let failure = gate
            .list(false, || {
                let answer = json!({
                    "actions": [{"CollectionID": "users", "Action": 1, "Status": 1}]
                });
                held.end_hold(HoldOutcome::Expired);
                Ok(answer)
            })
            .unwrap_err();

        assert_eq!(failure.to_string(), "the action gate expired while listing");
        assert!(held.released.is_set());
        assert!(gate.active.load_clone().is_none());
    }
}
