//! Following a deployment across a switch of its active device.
//!
//! An account's Vera deployment runs on every device, one active at a time.
//! When another device takes over without a handover, the blocks the
//! replaced device finalized above the new term's cut are void, although they
//! verify under the deployment's consensus key. The light client, built with
//! the deployment's genesis identifier, takes the new term only under its
//! certificate and drops the revision it voids; the height it follows then
//! goes down.
//!
//! What the node decided or confirmed from the void blocks rests on state the
//! deployment does not have. [`Follow`] keeps the provider from deciding or
//! sending anything while a certified term is unchecked
//! ([`Follow::admit`]), and [`reconcile`] checks it: the journal's
//! submissions the deployment no longer holds are sent again exactly as
//! signed and in order, and what a replay does not restore is owed again
//! through the outbox. Every decision is cached under [`Follow::epoch`], the
//! term last checked, so nothing cached before a term is served after it. A
//! term that may have voided more than the journal keeps fails closed for
//! good, with the reason (`proofs/tla/FollowDeployment.tla`). A device whose
//! own node is a backup sends nothing again: the requests stay owed until it
//! is active, and reads that cannot see them are served meanwhile
//! ([`Deferral`], `proofs/tla/FollowDeploymentStandby.tla`).

use std::sync::Arc;

use alloy_primitives::B256;
use defra_core::thread_bounds::MaybeBoxFuture;
use regolith::sync::Atom;

use crate::provider::ProviderError;

mod chain;
mod deferral;
pub(crate) mod effect;
#[cfg(test)]
mod fixtures;
mod holder;
pub(crate) mod journal;
mod lapse;
mod lost;
pub(crate) mod owed;
mod subtraction;

pub(crate) use chain::{replay_bound, ProviderChain};
pub(crate) use deferral::{Deferral, ReadScope};
pub(crate) use holder::HolderTrust;
pub(crate) use journal::{Confirmation, Journal, JournalError, RecoveryNeed};
pub(crate) use owed::owed_again;

use effect::{effect_of, Effect, Lost};
use journal::Floor;
use lost::{held_again, lost_effects, tainted_by, Losses};
use rapidhash::{HashSetExt, RapidHashSet};
pub(crate) mod report;
use report::Unrestorable;

pub(crate) use report::TakeoverReport;

/// The deployment, as the provider's reconcile needs to reach it.
pub(crate) trait Chain {
    /// Whether the deployment holds `submission`: its receipt is served at a
    /// revision the newest certified term admits.
    fn holds(&self, submission: B256) -> MaybeBoxFuture<'_, Result<bool, ProviderError>>;

    /// Sends the signed request `wire` again and waits for its receipt:
    /// whether it executed successfully, and the height and time of the
    /// block it was confirmed in, or that this device's node is a backup and
    /// nothing took it.
    fn replay<'a>(&'a self, wire: &'a [u8]) -> MaybeBoxFuture<'a, Result<Replay, ProviderError>>;

    /// Whether a permission of `policy` subtracts (`a - b`), so that a
    /// relationship added there can take access away. `true` when the
    /// policy cannot be read: a grant is then kept owed, never dropped.
    fn subtracts<'a>(&'a self, policy: &'a str) -> MaybeBoxFuture<'a, bool>;
}

/// What sending a request again came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Replay {
    /// The deployment confirmed it, executed or refused.
    Answered(Replayed),
    /// This device's node is a backup that took no submission, and no route
    /// to the active device took it: nothing was sent.
    Standby,
}

/// The receipt of a replayed request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Replayed {
    pub executed: bool,
    /// Refused because what it creates is already there.
    pub exists: bool,
    pub height: u64,
    /// The certified time of the block that executed or refused it, in Unix
    /// seconds: the time Vera judged its authority at.
    pub time: u64,
}

/// Where the provider stands with the deployment's terms: the term last
/// checked, whether changes it voided still wait to be owed again, and why
/// the node failed closed, if it did. Published whole, so a reader that sees
/// a term as checked also sees what still blocks admission with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Standing {
    handled: u64,
    undelivered: bool,
    closed: Option<Arc<str>>,
    recoverable: Option<RecoveryNeed>,
    /// The requests of a newer term that wait while this device is a backup.
    deferred: Option<Arc<Deferral>>,
}

impl Standing {
    /// The deferral, when it holds back the check of `certified`.
    fn waiting(&self, certified: u64) -> Option<&Deferral> {
        self.deferred
            .as_deref()
            .filter(|deferral| deferral.term() >= certified)
    }
}

/// [`Standing`], read on every decision without waiting.
pub(crate) struct Follow {
    standing: Atom<Standing>,
}

impl Default for Follow {
    fn default() -> Self {
        Self {
            standing: Atom::new(Standing::default()),
        }
    }
}

impl Follow {
    /// The state the journal records.
    pub(crate) fn from_journal(journal: &Journal) -> Self {
        let follow = Self::default();
        follow.update(journal);
        follow
    }

    /// Takes what `journal` records now, in one publication. Only the holder
    /// of the worker, which owns the journal, calls it. A deferral stays
    /// only while the journal still marks its replay and has not checked its
    /// term.
    pub(crate) fn update(&self, journal: &Journal) {
        let previous = self.standing.load_clone();
        let deferred = previous.deferred.filter(|deferral| {
            journal.closed().is_none()
                && journal.replaying().is_some()
                && journal.handled_term() < deferral.term()
        });
        self.standing.store(Standing {
            handled: previous.handled.max(journal.handled_term()),
            undelivered: !journal.undelivered().is_empty(),
            closed: journal.closed().map(Arc::from),
            recoverable: journal.recovery_needed(),
            deferred,
        });
    }

    /// Records that the check of `deferral`'s term waits for this device to
    /// be active. Only the holder of the worker calls it, after
    /// [`Follow::update`].
    pub(crate) fn defer(&self, deferral: Deferral) {
        let previous = self.standing.load_clone();
        self.standing.store(Standing {
            deferred: Some(Arc::new(deferral)),
            ..previous
        });
    }

    /// How many signed requests wait for this device to be active.
    pub(crate) fn owed_replays(&self) -> usize {
        self.standing
            .load_clone()
            .deferred
            .map_or(0, |deferral| deferral.requests())
    }

    /// Whether requests a term voided wait for this device to be active.
    pub(crate) fn is_deferred(&self) -> bool {
        self.standing.load_clone().deferred.is_some()
    }

    /// Whether the deferral holds back the check of `certified`: a read it
    /// refuses is refused without checking again.
    pub(crate) fn waits(&self, certified: u64) -> bool {
        self.standing.load_clone().waiting(certified).is_some()
    }

    /// Whether the node could not tell what a term voided.
    pub(crate) fn is_closed(&self) -> bool {
        self.standing.load_clone().closed.is_some()
    }

    /// Whether the node, closed, can rebuild from its own state.
    pub(crate) fn needs_recovery(&self) -> bool {
        self.standing.load_clone().recoverable.is_some()
    }

    /// Whether changes a term voided are still to be owed again.
    pub(crate) fn has_undelivered(&self) -> bool {
        self.standing.load_clone().undelivered
    }

    /// The term last checked, or whose check waits for this device to be
    /// active: part of every cached decision's key.
    pub(crate) fn epoch(&self) -> u64 {
        let standing = self.standing.load_clone();
        standing
            .deferred
            .as_ref()
            .map_or(standing.handled, |deferral| {
                standing.handled.max(deferral.term())
            })
    }

    /// Whether the provider may send while `certified` is the newest term
    /// its light client holds a certificate of, and if so the term last
    /// checked. It may not while that term is unchecked or its requests wait
    /// for this device to be active, while changes it voided are still to be
    /// owed again, or once the node could not tell what a term voided.
    pub(crate) fn admit(&self, certified: u64) -> Result<u64, ProviderError> {
        let standing = self.standing.load_clone();
        if let Some(reason) = &standing.closed {
            return Err(ProviderError::Unavailable(reason.to_string()));
        }
        if let Some(deferral) = standing.waiting(certified) {
            return Err(deferral.refusal());
        }
        if certified > standing.handled || standing.undelivered {
            return Err(unchecked(certified));
        }
        Ok(standing.handled)
    }

    /// Whether the provider may answer a read about `scope`, and if so the
    /// epoch it answers at. As [`Follow::admit`], except that requests a
    /// term voided that wait for this device to be active refuse only the
    /// reads that could see what they change or what an earlier term left
    /// owed: the deferral's scope holds both ([`Deferral::of`]).
    pub(crate) fn admit_read(
        &self,
        certified: u64,
        scope: &ReadScope<'_>,
    ) -> Result<u64, ProviderError> {
        let standing = self.standing.load_clone();
        if let Some(reason) = &standing.closed {
            return Err(ProviderError::Unavailable(reason.to_string()));
        }
        match standing.waiting(certified) {
            Some(deferral) if deferral.covers(scope) => Err(deferral.refusal()),
            Some(deferral) => Ok(standing.handled.max(deferral.term())),
            None if certified > standing.handled || standing.undelivered => {
                Err(unchecked(certified))
            }
            None => Ok(standing.handled),
        }
    }

    /// Whether what was admitted at `epoch` still is: admitted now, and no
    /// term checked since. A read that a term check overtook was answered at
    /// a state the check may have found void.
    pub(crate) fn still(
        &self,
        epoch: u64,
        certified: u64,
        scope: &ReadScope<'_>,
    ) -> Result<(), ProviderError> {
        if self.admit_read(certified, scope)? != epoch {
            return Err(unchecked(certified));
        }
        Ok(())
    }
}

fn unchecked(certified: u64) -> ProviderError {
    ProviderError::Unavailable(format!(
        "the Vera deployment switched its active device (term {certified}); \
         submissions confirmed on blocks the switch voided are being checked again"
    ))
}

/// What checking a term came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reconciled {
    /// The term is checked; the report says what each replay came to.
    Checked { report: TakeoverReport },
    /// The node cannot tell what the term voided, for the reason given. It
    /// is recorded: the node stays closed across restarts. Its partial
    /// report says what the check had learnt when it stopped.
    Closed {
        reason: String,
        report: TakeoverReport,
    },
    /// This device's node is a backup: what the term voided waits, marked
    /// in the journal, for a check once the device is active.
    Deferred(Deferral),
}

/// Whether a check of `certified` that finishes now is the one that checks
/// it: the journal is open and has not handled the term. Only that check is
/// reported to the embedder; a later one only delivers what the term left
/// owed (`proofs/tla/TakeoverReport.tla`).
pub(crate) fn first_check(journal: &Journal, certified: u64) -> bool {
    journal.closed().is_none() && certified > journal.handled_term()
}

pub(crate) trait ReviseSubmission: FnMut(B256, bool) -> Result<(), ProviderError> {}

impl<F> ReviseSubmission for F where F: FnMut(B256, bool) -> Result<(), ProviderError> {}

/// Checks term `certified` against `journal` through `chain`: sends again
/// what the term voided and records what is to be owed again. `revise` is
/// told what each request sent again came to, before it is recorded. An error
/// leaves the term unchecked, with what was already learnt recorded, to be
/// checked again.
pub(crate) async fn reconcile<C, R>(
    journal: &mut Journal,
    chain: &C,
    certified: u64,
    revise: &mut R,
) -> Result<Reconciled, ProviderError>
where
    C: Chain,
    R: ReviseSubmission,
{
    if let Some(reason) = journal.closed() {
        return Ok(Reconciled::Closed {
            reason: reason.to_owned(),
            report: TakeoverReport {
                owed: journal.undelivered().to_vec(),
                ..TakeoverReport::default()
            },
        });
    }
    if certified <= journal.handled_term() {
        return Ok(Reconciled::Checked {
            report: TakeoverReport {
                owed: journal.undelivered().to_vec(),
                ..TakeoverReport::default()
            },
        });
    }
    let unfinished = journal.replaying();
    let from = match unfinished {
        // This term's replay was cut short: it is run again from the same
        // entry, whatever the deployment holds now.
        Some(replaying) if replaying.term == certified => Some(replaying.from),
        _ => {
            let scanned = match scan(journal, chain).await? {
                Ok(first) => first,
                Err(reason) => {
                    journal.close_recoverable(reason.clone()).map_err(failure)?;
                    return Ok(Reconciled::Closed {
                        reason,
                        report: TakeoverReport::default(),
                    });
                }
            };
            // An earlier term's replay was cut short: its entries are sent
            // again too, whether or not this term kept them.
            match (scanned, unfinished) {
                (Some(first), Some(replaying)) => Some(first.min(replaying.from)),
                (first, None) => first,
                (None, Some(replaying)) => Some(replaying.from),
            }
        }
    };
    let mut losses = Losses {
        owed: journal.undelivered().to_vec(),
        ..Losses::default()
    };
    if let Some(from) = from {
        // Marked before the first replay: a refused replay is held at once,
        // and from then on only this mark says its effect was lost. The
        // same mark, left by a check this device's backup role held back,
        // is not written again.
        let mark = journal::Replaying {
            term: certified,
            from,
        };
        if journal.replaying() != Some(mark) {
            journal.begin_replay(certified, from).map_err(failure)?;
        }
        let mut tainted = tainted_by(&losses.owed);
        let resent: Vec<u64> = journal
            .sequences()
            .filter(|sequence| *sequence >= from)
            .collect();
        for sequence in resent {
            let entry = journal.entry(sequence).map_err(failure)?;
            let replayed = match chain.replay(&entry.wire).await? {
                Replay::Answered(replayed) => replayed,
                // A backup sends nothing: every request from the mark on
                // stays owed, and the check runs again once it is active.
                Replay::Standby => {
                    return Ok(Reconciled::Deferred(
                        Deferral::of(certified, journal, from).map_err(failure)?,
                    ));
                }
            };
            // Whatever else names this request learns what it came to on
            // the history the deployment has now.
            revise(entry.submission, replayed.executed)?;
            let effect = effect_of(&entry.wire);
            let held = held_again(&effect, replayed);
            let restricting = if held {
                RapidHashSet::new()
            } else {
                restricting(chain, &effect, replayed.time).await
            };
            let expired = |change: &Lost| {
                lapse::lapsed(change.token(), replayed.time)
                    && !restricting.contains(change.object().0)
            };
            lost_effects(&mut losses, &mut tainted, effect, held, &expired);
            journal
                .record(&Confirmation {
                    height: replayed.height,
                    success: Some(replayed.executed),
                    ..entry
                })
                .map_err(failure)?;
        }
    }
    warn_refused(&losses);
    journal
        .handled(certified, losses.owed.clone())
        .map_err(failure)?;
    Ok(Reconciled::Checked {
        report: TakeoverReport {
            applied: losses.applied,
            owed: losses.owed,
            unrestorable: losses.unrestorable,
        },
    })
}

/// The policies of the grants in `effect` whose authority had run out at
/// `block_time` and where a permission subtracts: such a grant can take
/// access away, so it stays owed although it expired.
async fn restricting<C>(chain: &C, effect: &Effect, block_time: u64) -> RapidHashSet<String>
where
    C: Chain,
{
    let changes = match effect {
        Effect::Owed(change) => std::slice::from_ref(change),
        Effect::Batched(changes, _) => changes.as_slice(),
        Effect::PolicyCreation { .. } | Effect::Other => &[],
    };
    let mut asked = RapidHashSet::new();
    let mut restricting = RapidHashSet::new();
    for change in changes {
        let policy = change.object().0;
        if matches!(change, Lost::Relationship { add: true, .. })
            && lapse::lapsed(change.token(), block_time)
            && asked.insert(policy.to_owned())
            && chain.subtracts(policy).await
        {
            restricting.insert(policy.to_owned());
        }
    }
    restricting
}

/// The first journaled sequence the deployment no longer holds, asking
/// newest first and stopping at the first one held (`None` when it holds the
/// newest), or why the journal cannot vouch for what the term voided when it
/// holds none of them.
async fn scan<C>(journal: &Journal, chain: &C) -> Result<Result<Option<u64>, String>, ProviderError>
where
    C: Chain,
{
    let mut first_missing = None;
    for sequence in journal.sequences().rev().collect::<Vec<_>>() {
        let entry = journal.entry(sequence).map_err(failure)?;
        if chain.holds(entry.submission).await? {
            return Ok(Ok(first_missing));
        }
        first_missing = Some(sequence);
    }
    Ok(match uncovered(journal.floor(), chain).await? {
        Some(reason) => Err(reason),
        None => Ok(first_missing),
    })
}

/// Why the journal cannot vouch for what lies below its oldest entry, when
/// the term may have voided that too.
async fn uncovered<C>(floor: Option<&Floor>, chain: &C) -> Result<Option<String>, ProviderError>
where
    C: Chain,
{
    Ok(match floor {
        None => None,
        Some(Floor::Pruned {
            sequence,
            submission,
        }) => (!chain.holds(*submission).await?).then(|| {
            format!(
                "the Vera deployment switched its active device and voided submissions this \
                 node confirmed at or below sequence {sequence}, older than the {} it keeps; \
                 registrations and relationship changes among them may be lost. Re-register \
                 and re-share the documents changed then, and restart the node with a new \
                 worker directory",
                journal::MAX_CONFIRMATIONS
            )
        }),
        Some(Floor::Unjournaled { before }) => Some(format!(
            "the Vera deployment switched its active device and may have voided submissions \
             this node signed before it kept a journal of them (sequences below {before}); \
             registrations and relationship changes among them may be lost. Re-register and \
             re-share the documents changed then, and restart the node with a new worker \
             directory"
        )),
    })
}

fn failure(error: JournalError) -> ProviderError {
    ProviderError::Unavailable(error.to_string())
}

/// Logs the replays that left documents unreadable, so a node with no bus
/// to publish its takeover report to still says so.
fn warn_refused(losses: &Losses) {
    for lost in &losses.unrestorable {
        match lost {
            Unrestorable::PolicyCreation { policy_id, .. } => tracing::warn!(
                %policy_id,
                "a policy a Vera term voided was refused when sent again; it is gone and the \
                 documents under it cannot be read until it is created again"
            ),
            Unrestorable::Expired { change, deadline } => {
                let (policy_id, resource, object) = change.object();
                tracing::warn!(
                    %policy_id,
                    %resource,
                    %object,
                    deadline,
                    "a grant a Vera term voided was refused when sent again after its \
                     authority expired; it is not owed again"
                );
            }
        }
    }
    if losses.other > 0 {
        tracing::warn!(
            refused = losses.other,
            "requests a Vera term voided were refused when sent again and could not be read; \
             if one created a policy, the documents under it cannot be read until it is \
             created again"
        );
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "standby_tests.rs"]
mod standby_tests;

#[cfg(test)]
#[path = "standby_rpc_tests.rs"]
mod standby_rpc_tests;
