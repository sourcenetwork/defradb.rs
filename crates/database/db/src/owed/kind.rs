//! What a kind of owed work tells the drain.

use datastore::BasicTxn;
use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSend, MaybeSync};
use rapidhash::RapidHashSet;

use super::{PageSize, Target};
use crate::database::DB;

/// One kind of owed work. Each page is planned, prepared, then applied in a
/// transaction that may run more than once.
pub(crate) trait Kind: MaybeSend + MaybeSync + 'static {
    /// One page of work, read on a snapshot and handed to [`Kind::apply`].
    type Plan: MaybeSend + MaybeSync + 'static;
    type Error: std::error::Error + From<datastore::Error> + MaybeSend + 'static;

    /// The name its targets carry, in logs and status.
    fn name(&self) -> &'static str;

    /// Every target that may owe work, each with a label for logs. The sweep
    /// visits them all.
    async fn targets(&self, db: &DB) -> Result<Vec<(String, Target)>, Self::Error>;

    /// The label of `target` if it is there now. Kinds with many targets
    /// override this so a lane does not list them all.
    async fn target(&self, db: &DB, target: Target) -> Result<Option<String>, Self::Error> {
        Ok(self
            .targets(db)
            .await?
            .into_iter()
            .find(|(_, listed)| *listed == target)
            .map(|(label, _)| label))
    }

    /// The next page of `target`'s waiting list, read on a snapshot. Work
    /// owed after it stays owed.
    async fn plan(
        &self,
        db: &DB,
        label: &str,
        target: Target,
        page: &Page,
    ) -> Result<Planned<Self::Plan, Self::Error>, Self::Error>;

    /// Fetches what the page needs from outside the database, once, before
    /// its transaction: the transaction may run again and must not fetch.
    async fn prepare(&self, _db: &DB, plan: Self::Plan) -> Result<Self::Plan, Self::Error> {
        Ok(plan)
    }

    /// Applies the page inside the transaction.
    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        plan: &'t Self::Plan,
    ) -> MaybeBoxFuture<'t, Result<Worked<Self::Error>, Self::Error>>;

    /// `source`, naming the target it failed on.
    fn failed(&self, label: &str, target: Target, source: Self::Error) -> Self::Error;
}

/// What the drain asks a page to take.
pub(crate) struct Page {
    pub(crate) size: PageSize,
    /// Items to carry forward untried: they failed and wait for a retry.
    pub(crate) skip: RapidHashSet<u64>,
    /// Items that failed before and are asked again, after the others.
    pub(crate) retried: RapidHashSet<u64>,
}

/// What planning a page found.
pub(crate) enum Planned<P, E> {
    /// Nothing is owed.
    Nothing,
    /// The page is decided without a transaction.
    Done(Worked<E>),
    Apply(P),
}

/// What a page did.
pub(crate) struct Worked<E> {
    /// Items whose work is done.
    pub(crate) moved: Vec<u64>,
    /// Items that failed, each with why. Each stays owed.
    pub(crate) failed: Vec<(u64, E)>,
    /// Whether some item is owed again at the log's tail.
    pub(crate) carried: bool,
    /// Whether the log shrank, so another page may find more to do.
    pub(crate) progressed: bool,
    /// Whether the page stopped at its size, so more may be owed behind it.
    pub(crate) full: bool,
}

impl<E> Default for Worked<E> {
    fn default() -> Self {
        Self {
            moved: Vec::new(),
            failed: Vec::new(),
            carried: false,
            progressed: false,
            full: false,
        }
    }
}
