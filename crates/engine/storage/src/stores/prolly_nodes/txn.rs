//! The transactions prolly nodes and the root list are read and staged in.

use bytes::Bytes;
use defra_core::thread_bounds::MaybeBoxFuture;

use crate::corekv::{MaybeSendSync, RetryTxn, Txn};

/// The future a [`ProllyTxn`] call returns.
pub type ProllyTxnFuture<'txn, T> = MaybeBoxFuture<'txn, crate::corekv::Result<T>>;

/// A transaction a [`super::Publication`] is staged in and reclaim reads
/// from, over the store's own keys, unprefixed: a retry attempt, an explicit
/// transaction, a snapshot, or a layer's view of one (datastore's
/// `RootView`, which the owed-work drain's transaction hands out).
pub trait ProllyTxn: MaybeSendSync {
    /// The value under `key`, read in the transaction.
    fn read<'txn>(&'txn self, key: &'txn [u8]) -> ProllyTxnFuture<'txn, Option<Bytes>>;

    /// Writes `value` under `key` in the transaction.
    fn write<'txn>(&'txn mut self, key: &'txn [u8], value: &'txn [u8])
        -> ProllyTxnFuture<'txn, ()>;
}

impl<'view> ProllyTxn for dyn Txn + 'view {
    fn read<'txn>(&'txn self, key: &'txn [u8]) -> ProllyTxnFuture<'txn, Option<Bytes>> {
        self.get(key)
    }

    fn write<'txn>(
        &'txn mut self,
        key: &'txn [u8],
        value: &'txn [u8],
    ) -> ProllyTxnFuture<'txn, ()> {
        self.set(key, value)
    }
}

impl<'view> ProllyTxn for dyn RetryTxn + 'view {
    fn read<'txn>(&'txn self, key: &'txn [u8]) -> ProllyTxnFuture<'txn, Option<Bytes>> {
        self.get(key)
    }

    fn write<'txn>(
        &'txn mut self,
        key: &'txn [u8],
        value: &'txn [u8],
    ) -> ProllyTxnFuture<'txn, ()> {
        self.set(key, value)
    }
}
