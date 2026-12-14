//! The task that submits, by itself, what a node owes a remote document ACP.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use storage::corekv::Store;

use super::{ExternalDocumentAcp, RedriveMode};
use crate::pending::PENDING_PREFIX;
use crate::{OwedSettlement, RedriveReport};

const FIRST_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Immediate pass requested (a commit staged changes or voided effects were
/// restored).
pub(super) const WAKE_NOW: u8 = 1 << 0;
/// Retry requested after back-off (a synchronous pass or commit hook left
/// retryable work).
pub(super) const WAKE_RETRY: u8 = 1 << 1;
/// Reset any longer back-off accumulated while the provider was unavailable
/// (for example after a device takeover or voided term).
pub(super) const WAKE_RESET_BACKOFF: u8 = 1 << 2;

/// Unified wake notification and atomic bitmask shared between callers and
/// the background drainer. All pending wake bits are read and cleared in a
/// single `swap(0, Ordering::AcqRel)` so there are no torn reads across
/// separate flags.
pub(crate) struct DrainerWake {
    notify: regolith::sync::Notify,
    flags: AtomicU8,
}

impl DrainerWake {
    pub(crate) fn new() -> Self {
        Self {
            notify: regolith::sync::Notify::new(),
            flags: AtomicU8::new(0),
        }
    }

    /// Wake the drainer to run a pass right away.
    pub(crate) fn wake_now(&self) {
        self.flags.fetch_or(WAKE_NOW, Ordering::Release);
        self.notify.notify_one();
    }

    /// Wake the drainer to retry after back-off, optionally resetting any
    /// longer back-off from earlier failures.
    pub(crate) fn schedule_retry(&self, reset_backoff: bool) {
        let bits = if reset_backoff {
            WAKE_RETRY | WAKE_RESET_BACKOFF
        } else {
            WAKE_RETRY
        };
        self.flags.fetch_or(bits, Ordering::Release);
        self.notify.notify_one();
    }

    /// Atomically take and clear all currently pending wake bits without
    /// waiting.
    pub(crate) fn take(&self) -> u8 {
        self.flags.swap(0, Ordering::AcqRel)
    }

    /// Wait until at least one wake bit is set, then atomically take and clear
    /// all pending wake bits.
    pub(crate) async fn wait(&self) -> u8 {
        loop {
            let notified = self.notify.notified();
            let flags = self.flags.swap(0, Ordering::AcqRel);
            if flags != 0 {
                return flags;
            }
            notified.await;
            let flags = self.flags.swap(0, Ordering::AcqRel);
            if flags != 0 {
                return flags;
            }
        }
    }
}

/// The wait after a pass that should be tried again: twice the last, from
/// `first` up to `max`.
#[derive(Debug)]
struct Backoff {
    first: Duration,
    max: Duration,
    last: Option<Duration>,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(FIRST_BACKOFF, MAX_BACKOFF)
    }
}

impl Backoff {
    fn new(first: Duration, max: Duration) -> Self {
        Self {
            first,
            max: max.max(first),
            last: None,
        }
    }

    fn next(&mut self) -> Duration {
        let next = self
            .last
            .map_or(self.first, |last| last.saturating_mul(2).min(self.max));
        self.last = Some(next);
        next
    }

    fn reset(&mut self) {
        self.last = None;
    }
}

/// Run passes over everything `gate` owes (registrations and relationship
/// changes) until the task is stopped. A pass that leaves retryable work waits
/// with bounded exponential back-off (1s doubling up to 60s), interruptible by
/// a commit or takeover wake. Final refusals and entries waiting for authority
/// are not retried automatically.
pub async fn drain_owed_changes<S>(gate: Arc<ExternalDocumentAcp<S>>)
where
    S: Store + 'static,
{
    drain_owed_changes_with_backoff(gate, FIRST_BACKOFF, MAX_BACKOFF).await;
}

/// [`drain_owed_changes`] with caller-chosen back-off bounds, for tests.
pub async fn drain_owed_changes_with_backoff<S>(
    gate: Arc<ExternalDocumentAcp<S>>,
    first: Duration,
    max: Duration,
) where
    S: Store + 'static,
{
    let mut backoff = Backoff::new(first, max);
    let mut startup_from = Some(PENDING_PREFIX.to_vec());
    let mut logged_startup = false;
    loop {
        if gate.take_wake_flags() & WAKE_RESET_BACKOFF != 0 {
            backoff.reset();
        }
        let (registrations, changes, mut retry, next_startup_from) =
            match run_pass(&gate, startup_from.as_deref()).await {
                PassOutcome::Continue {
                    registrations,
                    changes,
                    retry,
                    next_startup_from,
                } => (registrations, changes, retry, next_startup_from),
                PassOutcome::Stop => return,
            };
        if !logged_startup && next_startup_from.is_none() {
            log_startup(registrations, changes);
            logged_startup = true;
        }
        startup_from = next_startup_from;

        let during = gate.take_wake_flags();
        if during & WAKE_RESET_BACKOFF != 0 {
            backoff.reset();
        }
        if during & WAKE_NOW != 0 {
            continue;
        }
        if during & WAKE_RETRY != 0 {
            retry = true;
        }

        loop {
            if !retry {
                backoff.reset();
                let flags = gate.wait_for_wake().await;
                if flags & WAKE_RESET_BACKOFF != 0 {
                    backoff.reset();
                }
                if flags & WAKE_NOW != 0 {
                    break;
                }
                if flags & WAKE_RETRY != 0 {
                    retry = true;
                    continue;
                }
                break;
            }

            let wait = backoff.next();
            log_retry_wait(&gate, wait).await;
            let Ok(delay) = workers::delay(wait) else {
                return;
            };
            let mut deadline = std::pin::pin!(delay);
            let mut restarted = false;
            loop {
                let mut wake_fut = std::pin::pin!(gate.wait_for_wake());
                match super::before(deadline.as_mut(), wake_fut.as_mut()).await {
                    None => break,
                    Some(flags) => {
                        if flags & WAKE_RESET_BACKOFF != 0 {
                            backoff.reset();
                            if flags & WAKE_NOW != 0 {
                                break;
                            }
                            restarted = true;
                            break;
                        }
                        if flags & WAKE_NOW != 0 {
                            break;
                        }
                        // A plain `WAKE_RETRY` arriving while already sleeping
                        // in back-off keeps the current deadline without
                        // cutting the sleep short or sleeping twice.
                    }
                }
            }
            if !restarted {
                break;
            }
        }
    }
}

enum PassOutcome {
    Continue {
        registrations: RedriveReport,
        changes: OwedSettlement,
        retry: bool,
        next_startup_from: Option<Vec<u8>>,
    },
    Stop,
}

async fn run_pass<S>(gate: &ExternalDocumentAcp<S>, startup_from: Option<&[u8]>) -> PassOutcome
where
    S: Store + 'static,
{
    let mode = match startup_from {
        Some(from) => RedriveMode::AllNonFinalFrom(from),
        None => RedriveMode::StagedOnly,
    };
    let (registrations, changes, next_startup_from) = match gate.drain_owed_pass(mode).await {
        Ok(reports) => reports,
        Err(error) if is_terminal(&error) => {
            tracing::error!(
                %error,
                "Owed ACP entries are in a layout this version cannot read; the drainer stops"
            );
            return PassOutcome::Stop;
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "Could not read owed ACP entries; they stay owed"
            );
            return PassOutcome::Continue {
                registrations: RedriveReport::default(),
                changes: OwedSettlement::default(),
                retry: true,
                next_startup_from: startup_from.map(|from| from.to_vec()),
            };
        }
    };
    let retry = registrations.wants_another_pass() || changes.wants_another_pass();
    PassOutcome::Continue {
        registrations,
        changes,
        retry,
        next_startup_from,
    }
}

fn log_startup(registrations: RedriveReport, changes: OwedSettlement) {
    if registrations.settled > 0 {
        tracing::info!(
            settled = registrations.settled,
            failed = registrations.failed,
            retryable = registrations.retryable,
            provider_unavailable = registrations.provider_unavailable,
            "Settled ACP registrations owed from a previous run"
        );
    }
    if changes != OwedSettlement::default() {
        tracing::info!(
            settled = changes.settled,
            refused = changes.refused,
            discarded = changes.discarded,
            failed = changes.failed,
            awaiting_authority = changes.awaiting_authority,
            left = changes.left,
            retry = changes.retry,
            provider_unavailable = changes.provider_unavailable,
            "Submitted ACP relationship changes owed from a previous run"
        );
    }
}

async fn log_retry_wait<S>(gate: &ExternalDocumentAcp<S>, wait: Duration)
where
    S: Store + 'static,
{
    match gate.owed_count().await {
        Ok(count) => tracing::info!(
            ?wait,
            retryable_registrations = count.retryable_registrations,
            parked_registrations = count.parked_registrations,
            retryable_changes = count.retryable_changes,
            parked_changes = count.parked_changes,
            total_owed = count.total(),
            "Owed ACP work waits for retry"
        ),
        Err(error) => tracing::debug!(
            ?wait,
            %error,
            "Owed ACP work waits for the provider"
        ),
    }
}

fn is_terminal(error: &crate::Error) -> bool {
    matches!(error, crate::Error::LegacyOwedChanges { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_earlier_layout_stops_the_drainer_and_other_errors_do_not() {
        assert!(is_terminal(&crate::Error::LegacyOwedChanges { count: 1 }));
        assert!(!is_terminal(&crate::Error::Storage("busy".into())));
    }

    #[test]
    fn the_back_off_doubles_up_to_its_cap_and_starts_over_after_a_reset() {
        let mut backoff = Backoff::default();
        let waits: Vec<u64> = (0..8).map(|_| backoff.next().as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        backoff.reset();
        assert_eq!(backoff.next(), FIRST_BACKOFF);
    }

    #[test]
    fn drainer_wake_coalesces_bits_atomically() {
        workers::block_on(async {
            let wake = DrainerWake::new();
            wake.schedule_retry(false);
            wake.schedule_retry(true);
            wake.wake_now();
            let flags = wake.wait().await;
            assert_eq!(flags, WAKE_NOW | WAKE_RETRY | WAKE_RESET_BACKOFF);
            assert_eq!(wake.take(), 0);
        })
        .unwrap();
    }

    #[test]
    fn startup_redrive_resumes_unreached_refused_registrations_after_provider_unavailable_without_retrying_final_refusal(
    ) {
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        use identity::Did;
        use storage::corekv::{Store as _, Writer as _};
        use storage::RegolithStore;

        use crate::dac::DocumentACP;
        use crate::identity::Identity;
        use crate::outbox::{OwedAuthority, OwedState};
        use crate::pending::PendingRegistration;
        use crate::permission::DocumentPermission;
        use crate::Error;

        struct StartupProvider {
            unavailable: AtomicBool,
            doc1_calls: AtomicUsize,
            doc2_calls: AtomicUsize,
            doc3_calls: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl DocumentACP for StartupProvider {
            async fn register_doc_object(
                &self,
                _: &Did,
                _: &str,
                _: &str,
                doc_id: &str,
                _: &[crate::DerivedRelationship],
            ) -> crate::Result<()> {
                match doc_id {
                    "bae-1" => {
                        self.doc1_calls.fetch_add(1, Ordering::SeqCst);
                        Err(Error::PermissionDenied("final refusal".into()))
                    }
                    "bae-2" => {
                        self.doc2_calls.fetch_add(1, Ordering::SeqCst);
                        if self.unavailable.load(Ordering::SeqCst) {
                            Err(Error::ProviderUnavailable("not yet proposing".into()))
                        } else {
                            Ok(())
                        }
                    }
                    "bae-3" => {
                        self.doc3_calls.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    }
                    other => panic!("unexpected doc_id {other}"),
                }
            }

            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> crate::Result<bool> {
                Ok(false)
            }

            async fn check_doc_access(
                &self,
                _: &Identity,
                _: DocumentPermission,
                _: &str,
                _: &str,
                _: &str,
            ) -> crate::Result<bool> {
                Ok(false)
            }

            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> crate::Result<bool> {
                Ok(true)
            }

            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> crate::Result<bool> {
                Ok(true)
            }

            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> crate::Result<()> {
                Ok(())
            }
        }

        workers::block_on(async {
            let provider = Arc::new(StartupProvider {
                unavailable: AtomicBool::new(true),
                doc1_calls: AtomicUsize::new(0),
                doc2_calls: AtomicUsize::new(0),
                doc3_calls: AtomicUsize::new(0),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let creator = Did::new("did:key:startup").unwrap();

            // Record three previously parked non-create `Refused` registrations.
            for doc_id in ["bae-1", "bae-2", "bae-3"] {
                let mut reg = PendingRegistration::new(creator.clone(), "policy", "users", doc_id)
                    .with_authority(Ok(OwedAuthority::NodeKey), false);
                reg.state = OwedState::Refused {
                    reason: "prior run".into(),
                };
                reg.last_error = Some("prior run".into());
                let mut txn = gate.store.new_txn(false).await.unwrap();
                txn.set(&reg.key(), &reg.encode().unwrap()).await.unwrap();
                txn.commit().await.unwrap();
            }

            // Pass 1 (startup): visits `bae-1` (final refusal), stops at `bae-2`
            // on `ProviderUnavailable`, never reaches `bae-3`.
            let PassOutcome::Continue {
                registrations,
                retry,
                next_startup_from,
                ..
            } = run_pass(&gate, Some(PENDING_PREFIX)).await
            else {
                panic!("expected pass to continue");
            };
            assert!(registrations.provider_unavailable);
            assert!(retry);
            assert!(
                next_startup_from.is_some(),
                "startup cursor must stay active when provider was unavailable"
            );
            assert_eq!(provider.doc1_calls.load(Ordering::SeqCst), 1);
            assert_eq!(provider.doc2_calls.load(Ordering::SeqCst), 1);
            assert_eq!(provider.doc3_calls.load(Ordering::SeqCst), 0);

            // Pass 2 (provider back): resumes startup from `bae-2`, settles
            // `bae-2` and `bae-3`, clears startup cursor, and does NOT retry
            // `bae-1`'s already-final refusal.
            provider.unavailable.store(false, Ordering::SeqCst);
            let PassOutcome::Continue {
                registrations,
                retry,
                next_startup_from,
                ..
            } = run_pass(&gate, next_startup_from.as_deref()).await
            else {
                panic!("expected pass to continue");
            };
            assert_eq!(registrations.settled, 2);
            assert_eq!(registrations.failed, 0);
            assert!(!retry);
            assert!(next_startup_from.is_none());
            assert_eq!(
                provider.doc1_calls.load(Ordering::SeqCst),
                1,
                "already-visited final refusal bae-1 must not be retried"
            );
            assert_eq!(provider.doc2_calls.load(Ordering::SeqCst), 2);
            assert_eq!(provider.doc3_calls.load(Ordering::SeqCst), 1);
        })
        .unwrap();
    }

    #[test]
    fn a_refused_registration_whose_startup_lookup_fails_is_retried_after_the_sweep_ends() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        use identity::Did;
        use storage::corekv::{Reader as _, Store as _, Writer as _};
        use storage::RegolithStore;

        use crate::dac::DocumentACP;
        use crate::identity::Identity;
        use crate::outbox::{OwedAuthority, OwedState};
        use crate::pending::PendingRegistration;
        use crate::permission::DocumentPermission;
        use crate::Error;

        struct LookupFailsOnce {
            fail_lookup: AtomicBool,
            register_calls: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl DocumentACP for LookupFailsOnce {
            async fn register_doc_object(
                &self,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &[crate::DerivedRelationship],
            ) -> crate::Result<()> {
                self.register_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }

            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> crate::Result<bool> {
                if self.fail_lookup.swap(false, Ordering::SeqCst) {
                    return Err(Error::Storage("lookup failed transiently".into()));
                }
                Ok(false)
            }

            async fn check_doc_access(
                &self,
                _: &Identity,
                _: DocumentPermission,
                _: &str,
                _: &str,
                _: &str,
            ) -> crate::Result<bool> {
                Ok(false)
            }

            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> crate::Result<bool> {
                Ok(true)
            }

            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> crate::Result<bool> {
                Ok(true)
            }

            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> crate::Result<()> {
                Ok(())
            }
        }

        workers::block_on(async {
            let provider = Arc::new(LookupFailsOnce {
                fail_lookup: AtomicBool::new(true),
                register_calls: AtomicUsize::new(0),
            });
            let gate = ExternalDocumentAcp::new(
                provider.clone(),
                Arc::new(RegolithStore::in_memory().unwrap()),
            );
            let creator = Did::new("did:key:startup").unwrap();
            let mut reg = PendingRegistration::new(creator, "policy", "users", "bae-1")
                .with_authority(Ok(OwedAuthority::NodeKey), false);
            reg.state = OwedState::Refused {
                reason: "prior run".into(),
            };
            reg.last_error = Some("prior run".into());
            let mut txn = gate.store.new_txn(false).await.unwrap();
            txn.set(&reg.key(), &reg.encode().unwrap()).await.unwrap();
            txn.commit().await.unwrap();

            // Startup sweep: the lookup fails transiently, nothing is sent,
            // and the sweep reaches the end of the owed registrations.
            let PassOutcome::Continue {
                registrations,
                retry,
                next_startup_from,
                ..
            } = run_pass(&gate, Some(PENDING_PREFIX)).await
            else {
                panic!("expected pass to continue");
            };
            assert_eq!(registrations.retryable, 1);
            assert!(retry);
            assert!(next_startup_from.is_none());
            assert_eq!(provider.register_calls.load(Ordering::SeqCst), 0);

            // The staged-only retry the report asked for still sends it.
            let PassOutcome::Continue {
                registrations,
                retry,
                ..
            } = run_pass(&gate, None).await
            else {
                panic!("expected pass to continue");
            };
            assert_eq!(registrations.settled, 1, "{registrations:?}");
            assert!(!retry);
            assert_eq!(provider.register_calls.load(Ordering::SeqCst), 1);
            let txn = gate.store.new_txn(true).await.unwrap();
            assert!(txn.get(&reg.key()).await.unwrap().is_none());
        })
        .unwrap();
    }
}
