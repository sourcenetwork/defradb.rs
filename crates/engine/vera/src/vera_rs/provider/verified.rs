//! Light-client reads the chain can overtake, or answer late.
//!
//! The light client checks every answer at the newest state root it has
//! authenticated. A block finalized while an answer is on its way back makes
//! it refuse that answer ("ACP state changed during verification; retry the
//! request"), although nothing failed: the same read asked again is answered
//! at the newer root. Every proven read goes through [`verified`], which asks
//! again, at most [`ATTEMPTS`] times (`proofs/tla/VerifiedRead.tla`).
//!
//! A Vera node also answers a proven read with its busy code, `-32002`, when
//! the certificate of the revision the read asks for is not ready within the
//! node's evidence deadline, or when its proof slots are taken. The evidence
//! is late, not absent: the same read asked a moment later is answered. Such
//! a read is asked again after a pause for as long as [`BUSY_PATIENCE`] since
//! its first ask, as the submission client asks again on the same code. Each
//! pause is drawn between half of [`BUSY_PAUSE`] and all of it, 250 ms on
//! average, so readers
//! the node turned away together do not come back together and keep its
//! proof slots taken. The patience counts the requests' own time too: a node
//! that takes its full deadline to answer busy spends it in fewer asks. An
//! idle single-validator deployment finalizes a block only every ten
//! seconds, so its evidence can be that late.
//!
//! The light client also refuses a read outright while its newest revision
//! is older than its freshness limit ("verified revision is stale"): a
//! starved host finalized no block for that long. That is late too, not
//! wrong. The read waits for the header stream to bring the next revision,
//! for what is left of [`BUSY_PATIENCE`], and is asked again then; it is
//! never answered at the stale revision, and when none arrives in time the
//! stale refusal is its outcome.

use std::error::Error;
use std::fmt::Display;
use std::future::Future;
use std::time::{Duration, Instant};

use acp_light_client::{AcpLightClient, AssignmentReadError, HeaderChain, TransportError};
use alloy_primitives::B256;
use inputs::Jitter;
use regolith::sync::Lazy;

/// How many times one read is asked. A block has to finalize during every
/// round trip for a read to use them all. Eight attempts keep multi-proof
/// observations resilient on clusters finalizing 7–10 blocks/s without
/// adding meaningful worst-case latency.
pub(super) const ATTEMPTS: usize = 8;

/// How long, from its first ask, a read is asked again while the node
/// answers it is busy, or while waiting for a fresh revision.
const BUSY_PATIENCE: Duration = Duration::from_secs(30);

/// The longest wait before a read the node answered busy is asked again;
/// each wait is drawn between half of it and all of it. The waits average
/// 250 ms, so one reader asks a busy node as often as it did with a fixed
/// wait of that length, and only the readers' timing against each other
/// changes.
const BUSY_PAUSE: Duration = Duration::from_millis(333);

/// The JSON-RPC code a Vera node answers with when the evidence a read asks
/// for is not ready yet or its proof slots are taken.
const BUSY: i64 = -32002;

/// How the light client's refusal of an overtaken answer starts, both from
/// `HeaderChain::accept_response` and from
/// `AcpLightClient::verify_access_decision` (`vera-light-client:src/header_sync.rs`
/// and `vera-light-client:src/lib.rs` at the vera.rs rev Cargo.lock pins, whose
/// errors carry no type to match). A bump of the light client rechecks this
/// wording.
const OVERTAKEN: &str = "ACP state changed during";

/// The light client's refusal to read while its newest revision is older
/// than its freshness limit (`vera-light-client:src/freshness.rs` at the
/// vera.rs rev Cargo.lock pins). A bump of the light client rechecks this
/// wording.
const STALE: &str = "verified revision is stale";

/// One jitter for every read in the process: reads that draw from it
/// together draw different pauses.
static JITTER: Lazy<Jitter> = Lazy::new(Jitter::random);

/// A quiet home may have no new header to send after a missed challenge.
/// The stream owns the startup deadline even while a challenge is in flight.
pub(super) async fn initial_state(
    client: &AcpLightClient,
    followed: bool,
    deadline: Duration,
) -> crate::Result<()> {
    Box::pin(initial_state_with(
        &WallStartup { client },
        followed,
        deadline,
    ))
    .await
}

/// How long the backoff between startup challenges may grow.
const STARTUP_PAUSE_CAP: Duration = Duration::from_secs(2);

/// The startup race's two sources of authenticated state, and the clock its
/// retries run on: the home's light client, or a test's script.
trait Startup {
    /// Waits for the first header up to `deadline`; the timeout message on
    /// failure.
    async fn wait_for_height(&self, deadline: Duration) -> Result<(), String>;

    /// Authenticates the home's current state over its local channel.
    async fn refresh_local_home(&self) -> Result<(), String>;

    /// Waits `pause` before the next challenge.
    async fn sleep(&self, pause: Duration);

    /// The next pause: drawn between half of `full` and all of it.
    fn pause(&self, full: Duration) -> Duration;
}

/// The real startup: `AcpLightClient`'s header stream and local refresh,
/// timed by `nuclei`'s clock and the process jitter.
struct WallStartup<'a> {
    client: &'a AcpLightClient,
}

impl Startup for WallStartup<'_> {
    async fn wait_for_height(&self, deadline: Duration) -> Result<(), String> {
        Box::pin(self.client.wait_for_height(1, deadline))
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn refresh_local_home(&self) -> Result<(), String> {
        Box::pin(self.client.header_chain().refresh_local_home())
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn sleep(&self, pause: Duration) {
        Box::pin(nuclei::time::sleep(pause)).await;
    }

    fn pause(&self, full: Duration) -> Duration {
        JITTER.pause(full)
    }
}

/// Runs the startup race over `startup`: a header from the stream, or the
/// local witness succeeding after missed challenges (`proofs/tla/StartupState.tla`,
/// Challenge, Reject, Sleep, Accept, StreamState and Timeout).
async fn initial_state_with<S: Startup>(
    startup: &S,
    followed: bool,
    deadline: Duration,
) -> crate::Result<()> {
    let stream = async {
        startup.wait_for_height(deadline).await.map_err(|error| {
            crate::ProviderError::Config(format!("initial verified state: {error}"))
        })
    };
    let stream = Box::pin(stream);
    if !followed {
        return stream.await;
    }
    let witness = Box::pin(async {
        let mut pause = BUSY_PAUSE;
        while let Err(error) = startup.refresh_local_home().await {
            tracing::debug!(%error, "waiting for authenticated home evidence");
            startup.sleep(startup.pause(pause)).await;
            pause = (pause * 2).min(STARTUP_PAUSE_CAP);
        }
    });
    match futures::future::select(stream, witness).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right(((), _)) => Ok(()),
    }
}

/// The clock and the pauses a read's busy retries are timed on.
trait Pace {
    /// The time since the read's first ask.
    fn elapsed(&self) -> Duration;

    /// The next pause before asking a busy node again.
    fn pause(&self) -> Duration;

    /// Waits `pause`.
    async fn sleep(&self, pause: Duration);

    /// Waits at most `within` for a revision newer than the stale one the
    /// light client holds; whether one arrived.
    async fn fresh(&self, within: Duration) -> bool;
}

/// The wall clock, with pauses from [`JITTER`] and fresh revisions from the
/// light client's header stream.
struct WallPace<'a> {
    started: Instant,
    heads: &'a HeaderChain,
}

impl Pace for WallPace<'_> {
    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn pause(&self) -> Duration {
        JITTER.pause(BUSY_PAUSE)
    }

    async fn sleep(&self, pause: Duration) {
        nuclei::time::sleep(pause).await;
    }

    async fn fresh(&self, within: Duration) -> bool {
        let start = Instant::now();
        let next = self.heads.latest_height().saturating_add(1);
        let refresh = self.heads.refresh_local_home();
        let timeout = nuclei::time::sleep(within);
        match futures::future::select(std::pin::pin!(refresh), std::pin::pin!(timeout)).await {
            futures::future::Either::Left((Ok(_), _)) => true,
            futures::future::Either::Left((Err(_), _)) => self
                .heads
                .wait_for_height(next, within.saturating_sub(start.elapsed()))
                .await
                .is_ok(),
            futures::future::Either::Right(_) => false,
        }
    }
}

/// Runs `read` again while the chain overtakes its answer, at most
/// [`ATTEMPTS`] times in all, and while the node answers it is busy or the
/// revision `heads` holds is stale, for at most [`BUSY_PATIENCE`]; any other
/// outcome is returned as it is.
pub(in crate::vera_rs) async fn verified<T, E, F, Fut>(heads: &HeaderChain, read: F) -> Result<T, E>
where
    E: AsRef<dyn Error + Send + Sync + 'static> + Display,
    F: VerifiedCallback<T, E, Fut>,
    Fut: Future<Output = Result<T, E>>,
{
    edge::compat(async {
        let pace = WallPace {
            started: Instant::now(),
            heads,
        };
        verified_within(BUSY_PATIENCE, &pace, read).await
    })
    .await
}

/// [`verified`], timed on `pace`: a busy read is asked again only when the
/// drawn pause ends within `patience` of its first ask, and a read refused
/// for a stale revision only when a fresh one arrives within it
/// (`proofs/tla/VerifiedRead.tla`, AskStale, Woken, WaitOut).
async fn verified_within<T, E, F, Fut, P>(patience: Duration, pace: &P, mut read: F) -> Result<T, E>
where
    E: AsRef<dyn Error + Send + Sync + 'static> + Display,
    F: VerifiedCallback<T, E, Fut>,
    Fut: Future<Output = Result<T, E>>,
    P: Pace,
{
    let mut asked = 1;
    loop {
        match read().await {
            Err(error) if asked < ATTEMPTS && overtaken(&error) => asked += 1,
            Err(error) if busy(error.as_ref()) => {
                let pause = pace.pause();
                if pace.elapsed() + pause >= patience {
                    return Err(error);
                }
                pace.sleep(pause).await;
            }
            Err(error) if stale(&error) => {
                let left = patience.saturating_sub(pace.elapsed());
                if left.is_zero() || !pace.fresh(left).await {
                    return Err(error);
                }
            }
            outcome => return outcome,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(in crate::vera_rs) enum ProofReadError {
    #[error("{0}")]
    Current(#[from] acp_light_client::CurrentRecordError),
    #[error("{0}")]
    Provider(#[from] crate::ProviderError),
    #[error("{0}")]
    Assignment(#[from] AssignmentReadError),
    #[error("{0}")]
    Permission(#[from] vera_permission::PermissionError),
    #[error("{0}")]
    Report(
        #[source]
        #[cfg_attr(
            dylint_lib = "defra_code_shape",
            expect(
                erased_error_signature,
                reason = "the light client returns a report with no concrete error type"
            )
        )]
        Box<dyn Error + Send + Sync>,
    ),
}

impl ProofReadError {
    pub(super) fn report<Report>(error: Report) -> Self
    where
        Report: AsRef<dyn Error + Send + Sync + 'static>
            + Display
            + std::fmt::Debug
            + Send
            + Sync
            + 'static,
    {
        Self::Report(Box::new(ReportCause(error)))
    }
}

impl AsRef<dyn Error + Send + Sync> for ProofReadError {
    fn as_ref(&self) -> &(dyn Error + Send + Sync + 'static) {
        match self {
            Self::Current(error) => error,
            Self::Provider(error) => error,
            Self::Assignment(error) => error,
            Self::Permission(error) => error,
            Self::Report(error) => error.as_ref(),
        }
    }
}

/// The report's owned error conversion hides the concrete root type.
/// Retain the report and expose that root for transport classification.
#[derive(Debug)]
struct ReportCause<Report>(Report);

impl<Report> Display for ReportCause<Report>
where
    Report: Display,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Display::fmt(&self.0, f)
    }
}

#[cfg_attr(
    dylint_lib = "defra_code_shape",
    expect(
        manual_error_impl,
        reason = "the external report is not Error and exposes the concrete root only by borrowing"
    )
)]
impl<Report> Error for ReportCause<Report>
where
    Report: AsRef<dyn Error + Send + Sync + 'static> + Display + std::fmt::Debug,
{
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref())
    }
}

fn has_rpc_transport_error(error: &(dyn Error + 'static)) -> bool {
    let mut link = Some(error);
    while let Some(error) = link {
        if matches!(
            error.downcast_ref::<TransportError>(),
            Some(TransportError::Rpc { .. })
        ) {
            return true;
        }
        link = error.source();
    }
    false
}

/// Whether `error` is a genuine light-client overtaken refusal (from
/// `HeaderChain::accept_response` or `AcpLightClient::verify_access_decision`),
/// never a server-controlled JSON-RPC error payload.
pub(super) fn is_light_client_overtaken<E>(error: &E) -> bool
where
    E: AsRef<dyn Error + Send + Sync + 'static> + Display,
{
    !has_rpc_transport_error(error.as_ref()) && error.to_string().starts_with(OVERTAKEN)
}

pub(in crate::vera_rs) trait VerifiedCallback<T, E, Fut>:
    FnMut() -> Fut
where
    Fut: Future<Output = Result<T, E>>,
{
}

impl<Callback, T, E, Fut> VerifiedCallback<T, E, Fut> for Callback
where
    Callback: FnMut() -> Fut + ?Sized,
    Fut: Future<Output = Result<T, E>>,
{
}

fn overtaken<E>(error: &E) -> bool
where
    E: AsRef<dyn Error + Send + Sync + 'static> + Display,
{
    is_light_client_overtaken(error)
        || matches!(
            error.as_ref().downcast_ref::<crate::ProviderError>(),
            Some(crate::ProviderError::ProofsOvertaken(_))
        )
}

/// Whether a read failed late, not wrong: overtaken by a newer block, refused
/// at a stale revision, or answered with the node's busy code. A read that
/// still fails so after [`verified`]'s waits did not get its answer in time.
pub(super) fn late<E>(error: &E) -> bool
where
    E: AsRef<dyn Error + Send + Sync + 'static> + Display,
{
    overtaken(error) || stale(error) || busy(error.as_ref())
}

/// Whether the light client refused to read at a stale revision.
fn stale<E>(error: &E) -> bool
where
    E: Display,
{
    error.to_string().contains(STALE)
}

/// Whether the node answered with its busy code, anywhere in the error's
/// chain of causes.
fn busy(error: &(dyn Error + 'static)) -> bool {
    let mut link = Some(error);
    while let Some(error) = link {
        if let Some(TransportError::Rpc { code, .. }) = error.downcast_ref::<TransportError>() {
            return *code == BUSY;
        }
        link = error.source();
    }
    false
}

/// Snapshot of the header chain's head used to reconcile an overtaken direct
/// proof against cached light-client state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ObservedHead {
    pub height: u64,
    pub term: u64,
    pub module_state_root: B256,
}

/// Minimal light-client surface needed to reconcile a root mismatch before
/// retrying a multi-proof read.
pub(super) trait RootCacheSync {
    fn head(&self) -> Option<ObservedHead>;
    fn certified_term(&self) -> u64;
    fn invalidate_stale(&self, current_root: B256);
}

impl RootCacheSync for AcpLightClient {
    fn head(&self) -> Option<ObservedHead> {
        self.header_chain().state().map(|state| ObservedHead {
            height: state.height,
            term: state.term,
            module_state_root: state.module_state_root,
        })
    }

    fn certified_term(&self) -> u64 {
        self.header_chain()
            .certified_term_change()
            .map_or(0, |certificate| certificate.term)
    }

    fn invalidate_stale(&self, current_root: B256) {
        self.cache().invalidate_stale(current_root);
    }
}

/// Reconcile a light client's cache when a direct `proof_client` proof
/// (`found_root` at `found_height`, optionally in `found_term`) disagrees with
/// an earlier/cached proof at `expected_height`.
///
/// Direct `proof_client` reads bypass `AcpLightClient::accept_response`, so
/// when a newer finalized block arrives before the WebSocket header stream,
/// retrying without evicting the cache would keep reading the stale cached
/// policy at the old root. Evicting stale cache entries synchronously (without
/// blocking on `wait_for_height`, which can stall if header sync rejects a
/// stale header) lets the next retry fetch a live policy proof concurrently
/// with the other proofs and advance `HeaderChain` via `accept_response`,
/// while lagging or voided-term proofs never evict fresher cache entries
/// (`proofs/tla/ReconcileOvertakenRoot.tla`).
pub(super) fn reconcile_overtaken_root<S>(
    sync: &S,
    expected_height: u64,
    found_root: B256,
    found_height: u64,
    found_term: Option<u64>,
) where
    S: RootCacheSync,
{
    let head = sync.head();
    let certified_term = sync.certified_term();

    // A proof from an earlier (voided) term is strictly stale: never evict
    // entries valid at the newer term's head.
    if found_term.is_some_and(|term| term < certified_term) {
        if let Some(head) = head {
            sync.invalidate_stale(head.module_state_root);
        }
        return;
    }

    // A proof from a newer term than the header chain currently holds—or any
    // admitted term > 0 while the head is voided (`head.is_none()` after
    // `term::adopt` drops a voided head)—may have a height at or below the
    // voided head (a new term starts above its cut). Evict stale entries now.
    if found_term.is_some_and(|term| match head {
        Some(h) => term > h.term,
        None => term > 0,
    }) {
        sync.invalidate_stale(found_root);
        return;
    }

    // Same or unknown term: if the proof is not strictly newer than the
    // expected revision (for example, a lagging replica returned an older
    // height, or a term switch already moved the head to a lower height),
    // preserve entries valid at the current head.
    if found_height <= expected_height {
        if let Some(head) = head {
            sync.invalidate_stale(head.module_state_root);
        }
        return;
    }

    // Strictly newer than the expected revision: if the header chain has
    // already reached or passed `found_height`, evict against the current head;
    // otherwise evict stale entries against `found_root` so the next retry
    // misses cache and fetches a live proof at the newer root.
    if let Some(head) = head {
        if head.height >= found_height {
            sync.invalidate_stale(head.module_state_root);
            return;
        }
    }
    sync.invalidate_stale(found_root);
}

#[cfg(test)]
mod tests;
