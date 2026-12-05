//! Moves the wizard from step to step: checks and records what each screen
//! answered, runs the tasks and branches between screens, and stops at the
//! next screen.

use std::future::Future;

use identity::IdentityKeyType;

use super::graph::step;
use super::keys;
use super::step::{Condition, KeyKind, Labels, Step, StepId, Storage, StoredKeys, Task};
use crate::error::{Error, Result};

/// How a screen was answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Continue,
    Choice(usize),
    Toggles(Vec<bool>),
    Text(String),
}

/// Everything the screens answered, and the keyring held, that a later step reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Answers {
    pub storage: Option<Storage>,
    pub secret: Option<String>,
    pub stored: StoredKeys,
    pub keep_existing: bool,
    pub identity_key_type: Option<IdentityKeyType>,
    pub identity_key: Option<String>,
    pub peer_key: Option<String>,
    pub encryption_key: Option<String>,
    pub searchable_key: Option<String>,
    pub selected_keys: Vec<KeyKind>,
}

impl Answers {
    pub(crate) fn key(&self, kind: KeyKind) -> Option<&str> {
        match kind {
            KeyKind::Identity => self.identity_key.as_deref(),
            KeyKind::Peer => self.peer_key.as_deref(),
            KeyKind::Encryption => self.encryption_key.as_deref(),
            KeyKind::SearchableEncryption => self.searchable_key.as_deref(),
        }
    }

    /// Whether `kind` is in the keyring and the user chose to keep it.
    pub(crate) fn kept(&self, kind: KeyKind) -> bool {
        self.keep_existing && self.stored.present.contains(&kind)
    }

    /// Whether `kind` was in the keyring and the user chose to replace it, on
    /// the screen that warns what replacing costs.
    pub(crate) fn replaces(&self, kind: KeyKind) -> bool {
        !self.keep_existing && self.stored.present.contains(&kind)
    }

    /// The optional keys the key-type screen offers: those not kept.
    pub(crate) fn offered_keys(&self) -> Vec<KeyKind> {
        KeyKind::OPTIONAL
            .into_iter()
            .filter(|kind| !self.kept(*kind))
            .collect()
    }

    fn record(&mut self, id: StepId, outcome: &Outcome) {
        match (id, outcome) {
            (StepId::ExistingKeys, Outcome::Choice(index)) => {
                self.keep_existing = self.stored.usable() && *index == 0;
            }
            (StepId::IdentityKeyType, Outcome::Choice(index)) => {
                self.identity_key_type = Some(match index {
                    0 => IdentityKeyType::Ed25519,
                    1 => IdentityKeyType::Secp256k1,
                    _ => IdentityKeyType::Secp256r1,
                });
            }
            (StepId::SelectKeyTypes, Outcome::Toggles(selected)) => {
                self.selected_keys = self
                    .offered_keys()
                    .into_iter()
                    .zip(selected)
                    .filter(|(_, on)| **on)
                    .map(|(kind, _)| kind)
                    .collect();
            }
            (id, Outcome::Text(value)) => {
                let slot = match id {
                    StepId::SecretInput => &mut self.secret,
                    StepId::IdentityKeyInput => &mut self.identity_key,
                    StepId::PeerKeyInput => &mut self.peer_key,
                    StepId::EncryptionKeyInput => &mut self.encryption_key,
                    StepId::SearchableKeyInput => &mut self.searchable_key,
                    _ => return,
                };
                *slot = Some(value.clone());
            }
            _ => {}
        }
    }
}

/// The wizard's effects on the world, so the flow can run against a fake.
pub(crate) trait Effects {
    /// Does `task`, reading what it needs from `answers`.
    fn run(&mut self, task: Task, answers: &Answers) -> impl Future<Output = Result<()>>;

    /// Which of the wizard's keys the keyring holds, and whether they can be read.
    fn stored_keys(&mut self) -> Result<StoredKeys>;

    /// Whether `DEFRA_KEYRING_SECRET` is set and not empty, once the secret
    /// file is read.
    fn secret_set(&mut self) -> bool;
}

/// Where the flow stopped.
#[derive(Debug)]
pub(crate) enum Stop {
    /// A screen waits for the user.
    Screen(StepId),
    /// A task failed; the wizard shows the error and ends.
    Failed(Error),
    /// The wizard has no step left.
    Done,
}

/// Why `outcome` cannot be accepted on screen `id`, which then asks again.
pub(crate) fn check(
    id: StepId,
    outcome: &Outcome,
    answers: &Answers,
) -> std::result::Result<(), String> {
    let Outcome::Text(value) = outcome else {
        return Ok(());
    };
    let checked = match id {
        StepId::SecretInput if value.is_empty() => {
            return Err("the secret must not be empty".to_owned())
        }
        StepId::IdentityKeyInput => keys::check_identity(
            answers
                .identity_key_type
                .unwrap_or(IdentityKeyType::Secp256k1),
            value,
        )
        .map(drop),
        StepId::PeerKeyInput => keys::check(KeyKind::Peer, value).map(drop),
        StepId::EncryptionKeyInput => keys::check(KeyKind::Encryption, value).map(drop),
        StepId::SearchableKeyInput => keys::check(KeyKind::SearchableEncryption, value).map(drop),
        _ => Ok(()),
    };
    checked.map_err(|error| error.to_string())
}

/// Records how screen `id` was answered and returns the step after it.
pub(crate) fn answer(
    id: StepId,
    outcome: &Outcome,
    answers: &mut Answers,
    labels: &Labels,
) -> Option<StepId> {
    let shown = step(id, labels, answers);
    answers.record(id, outcome);
    match (shown, outcome) {
        (Step::Choice { next, .. }, Outcome::Choice(index)) => next.get(*index).copied().flatten(),
        (Step::Text { next, .. }, _)
        | (Step::Toggle { next, .. }, _)
        | (Step::Input { next, .. }, _) => next,
        _ => None,
    }
}

pub(crate) trait TaskObserver: FnMut(Task) {}

impl<Observer> TaskObserver for Observer where Observer: FnMut(Task) {}

/// Runs the tasks and branches from `at` until a screen, a failure or the end.
/// `on_task` is told before each task starts, so a long one can be shown.
pub(crate) async fn settle<E, F>(
    mut at: Option<StepId>,
    answers: &mut Answers,
    labels: &Labels,
    effects: &mut E,
    mut on_task: F,
) -> Stop
where
    E: Effects,
    F: TaskObserver,
{
    while let Some(id) = at {
        at = match step(id, labels, answers) {
            Step::Task { task, next } => {
                on_task(task);
                let done = match task {
                    Task::InspectKeyring => {
                        effects.stored_keys().map(|stored| answers.stored = stored)
                    }
                    // The keyring in use is the one whose task ran, however
                    // the screen before it offered it.
                    Task::UseKeyring(storage) => {
                        answers.storage = Some(storage);
                        effects.run(task, answers).await
                    }
                    task => effects.run(task, answers).await,
                };
                if let Err(error) = done {
                    return Stop::Failed(error);
                }
                next
            }
            Step::Branch {
                condition,
                when_true,
                when_false,
            } => {
                if holds(condition, answers, effects) {
                    when_true
                } else {
                    when_false
                }
            }
            _ => return Stop::Screen(id),
        };
    }
    Stop::Done
}

fn holds<E>(condition: Condition, answers: &Answers, effects: &mut E) -> bool
where
    E: Effects,
{
    match condition {
        Condition::SecretSet => effects.secret_set(),
        Condition::FileStorage => {
            matches!(answers.storage, Some(Storage::File | Storage::SystemdCreds))
        }
        Condition::AnyKeyStored => !answers.stored.present.is_empty(),
        Condition::AllKeysKept => KeyKind::ALL.into_iter().all(|kind| answers.kept(kind)),
        Condition::Kept(kind) => answers.kept(kind),
        Condition::AnyKeyToOffer => !answers.offered_keys().is_empty(),
    }
}

#[cfg(test)]
#[path = "../../../tests/wizard/flow.rs"]
mod tests;
