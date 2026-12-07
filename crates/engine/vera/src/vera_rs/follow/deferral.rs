//! Requests a term voided that wait while this device is a backup.
//!
//! A device that was active, stopped, and starts again as a backup of the
//! device that took over has its own node refuse every submission. The
//! requests the term voided cannot be sent again from it, and nothing relays
//! them. They stay owed: the journal keeps them and the replay mark names
//! the first one, so the check that runs once this device is active again
//! sends each once, in its order. Meanwhile the provider serves verified
//! reads, except on what those requests change: the deployment does not
//! hold them yet, so a read there could allow what the node took away
//! (`proofs/tla/FollowDeploymentStandby.tla`).

use rapidhash::{HashSetExt, RapidHashSet};

use super::effect::{effect_of, Effect, Lost};
use super::journal::{Journal, JournalError};
use super::lost::ObjectKey;
use crate::provider::ProviderError;

/// What a read is about, so a deferral refuses only the reads its requests
/// could change.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ReadScope<'a> {
    /// Nothing a waiting request changes is read (a policy's record: one a
    /// waiting request creates reads as absent, which allows nothing).
    Unscoped,
    /// One object's owner, registration, relationships or permissions.
    Object {
        policy: &'a str,
        resource: &'a str,
        object: &'a str,
    },
    /// The objects of a resource an actor holds a relation on. A waiting
    /// registration or grant only leaves an object out, so only a waiting
    /// revocation, archive or transfer there refuses it.
    Resource { policy: &'a str, resource: &'a str },
    /// Several objects of a policy at once.
    Policy { policy: &'a str },
}

/// The requests of one term that wait for this device to be active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Deferral {
    term: u64,
    requests: usize,
    objects: RapidHashSet<ObjectKey>,
    withdrawn: RapidHashSet<(String, String)>,
    policies: RapidHashSet<String>,
}

impl Deferral {
    /// The journal's entries from sequence `from` on, held back from the
    /// check of term `term`.
    pub(crate) fn of(term: u64, journal: &Journal, from: u64) -> Result<Self, JournalError> {
        let mut deferral = Self {
            term,
            requests: 0,
            objects: RapidHashSet::new(),
            withdrawn: RapidHashSet::new(),
            policies: RapidHashSet::new(),
        };
        for sequence in journal.sequences().filter(|sequence| *sequence >= from) {
            deferral.requests += 1;
            deferral.add(effect_of(&journal.entry(sequence)?.wire));
        }
        Ok(deferral)
    }

    fn add(&mut self, effect: Effect) {
        match effect {
            Effect::Owed(lost) => self.add_change(&lost),
            Effect::Batched(changes, _) => changes.iter().for_each(|lost| self.add_change(lost)),
            Effect::PolicyCreation { policy_id, .. } => {
                self.policies.insert(policy_key(&policy_id));
            }
            Effect::Other => {}
        }
    }

    fn add_change(&mut self, lost: &Lost) {
        let (policy, resource, object) = lost.object();
        let policy = policy_key(policy);
        if matches!(
            lost,
            Lost::Relationship { add: false, .. } | Lost::Archive { .. } | Lost::Transfer { .. }
        ) {
            self.withdrawn.insert((policy.clone(), resource.to_owned()));
        }
        self.objects
            .insert((policy.clone(), resource.to_owned(), object.to_owned()));
        self.policies.insert(policy);
    }

    /// The term whose check waits.
    pub(crate) fn term(&self) -> u64 {
        self.term
    }

    /// How many signed requests wait.
    pub(crate) fn requests(&self) -> usize {
        self.requests
    }

    /// Whether a read about `scope` could see what a waiting request changes.
    pub(crate) fn covers(&self, scope: &ReadScope<'_>) -> bool {
        match *scope {
            ReadScope::Unscoped => false,
            ReadScope::Object {
                policy,
                resource,
                object,
            } => {
                self.objects
                    .contains(&(policy_key(policy), resource.to_owned(), object.to_owned()))
            }
            ReadScope::Resource { policy, resource } => self
                .withdrawn
                .contains(&(policy_key(policy), resource.to_owned())),
            ReadScope::Policy { policy } => self.policies.contains(&policy_key(policy)),
        }
    }

    /// Why a read or a submission waits for this device to be active.
    pub(crate) fn refusal(&self) -> ProviderError {
        ProviderError::Unavailable(format!(
            "this device's Vera node is a backup: {} requests it confirmed before the \
             deployment switched its active device (term {}) are owed and are sent again \
             once this device is active; what they change is not decided until then",
            self.requests, self.term
        ))
    }
}

/// A policy ID as the journal's requests name it: lowercase hex, no prefix.
fn policy_key(policy: &str) -> String {
    policy.trim_start_matches("0x").to_ascii_lowercase()
}

#[cfg(test)]
#[path = "deferral_tests.rs"]
mod tests;
