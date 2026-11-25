//! Mock executors for testing HTTP routes.

use kovan::Atom;

mod backup;
mod block;
mod collections;
mod doc_acp;
mod encrypted_index;
mod index;
mod nac;
mod p2p;
mod query;
mod rest;

pub use backup::{FailingMockBackupOperations, MockBackupOperations};
pub use block::MockBlockOperations;
pub use collections::MockCollectionManagementOperations;
pub use doc_acp::MockDocumentAcpOperations;
pub use encrypted_index::MockEncryptedIndexOperations;
pub use index::{FailingMockIndexOperations, MockIndexOperations};
pub use nac::{FailingMockNodeAcpOperations, MockNodeAcpOperations};
pub use p2p::{FailingMockP2POperations, MockP2POperations};
pub use query::{FailingMockExecutor, MockQueryExecutor};
pub use rest::{FailingMockRestOperations, MockRestOperations};

/// Applies `f` to a private copy of `atom`'s vector and publishes it, retrying
/// until no concurrent writer replaced the value in between.
fn update_vec<T, R>(atom: &Atom<Vec<T>>, mut f: impl UpdateVecCallback<T, R>) -> R
where
    T: Clone + Send + Sync + 'static,
{
    loop {
        let current = atom.load();
        let mut next = (*current).clone();
        let result = f(&mut next);
        if atom.compare_and_swap(&current, next).is_ok() {
            return result;
        }
    }
}

trait UpdateVecCallback<T, R>: FnMut(&mut Vec<T>) -> R
where
    T: Clone + Send + Sync + 'static,
{
}

impl<CallbackImplementation, T, R> UpdateVecCallback<T, R> for CallbackImplementation
where
    T: Clone + Send + Sync + 'static,
    CallbackImplementation: FnMut(&mut Vec<T>) -> R + ?Sized,
{
}
