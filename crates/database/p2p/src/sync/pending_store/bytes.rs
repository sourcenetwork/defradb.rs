//! The record and the bytes it spends commit together. The ordinary counter
//! reads are validated by the engine: a concurrent writer cannot spend the
//! same headroom, even before ordered callbacks have reached the view.

use std::sync::Arc;

use datastore::{BasicTxn, NamespaceView, Result};
use rapidhash::RapidHashMap;
use storage::corekv::IterOptions;
use storage::keys::systemstore::{P2PPendingDagKey, P2PQuarantinedDagKey};
use workers::Budget;

use super::store::{on_commit, SCOPE_PREFIX};
use super::{meta, Admission, PersistedView};

pub(super) const TOTAL: &[u8] = b"/p2p/pending_dag_bytes";
const PEERS: &[u8] = b"/p2p/pending_dag_bytes/";

/// Signed differences let a replacement spend just its growth, even when
/// registration writes the child before retiring the parent. A sweep starts
/// from all the stored rows instead, then applies the same deletions.
#[derive(Default)]
pub(super) struct ByteChanges {
    sources: RapidHashMap<String, i128>,
    total: i128,
    rebuilt: bool,
}

impl ByteChanges {
    fn adjust(&mut self, source: &str, amount: i128) {
        self.total += amount;
        if let Some(bytes) = self.sources.get_mut(source) {
            *bytes += amount;
        } else {
            self.sources.insert(source.to_owned(), amount);
        }
    }

    pub(super) fn add(&mut self, key: &[u8], value: &[u8]) {
        self.adjust(source(key, value), key.len() as i128 + value.len() as i128);
    }

    pub(super) fn subtract(&mut self, key: &[u8], value: &[u8]) {
        self.adjust(
            source(key, value),
            -(key.len() as i128 + value.len() as i128),
        );
    }

    /// Replace one row using its actual encoded bytes, including private fields.
    pub(super) async fn set(
        &mut self,
        store: &NamespaceView,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        if let Some(previous) = store.get(key).await? {
            self.subtract(key, &previous);
        }
        self.add(key, value);
        store.set(key, value).await
    }

    pub(super) async fn delete(&mut self, store: &NamespaceView, key: &[u8]) -> Result<()> {
        if let Some(previous) = store.get(key).await? {
            self.subtract(key, &previous);
            store.delete(key).await?;
        }
        Ok(())
    }

    /// The sweep has already counted the live rows in its validated scan.
    pub(super) async fn complete_sweep(&mut self, store: &NamespaceView) -> Result<()> {
        self.scan(store, SCOPE_PREFIX.to_vec()).await?;
        self.scan(store, P2PQuarantinedDagKey::p2p_quarantined_dag_prefix())
            .await?;
        self.rebuilt = true;
        Ok(())
    }

    async fn scan(&mut self, store: &NamespaceView, prefix: Vec<u8>) -> Result<()> {
        let mut rows = store.iterator(validated(prefix)).await?;
        let mut budget = Budget::new(1024);
        while let Some(row) = rows.next().await? {
            self.add(&row.key, &row.value);
            budget.spend(1).await;
        }
        rows.close().await?;
        Ok(())
    }

    /// Older stores and seeded records need an initial census. A debit larger
    /// than a stored balance also requires a census, never a wrapping refund.
    async fn balances(&self, store: &NamespaceView) -> Result<Self> {
        if let Some(total) = count(store, TOTAL).await? {
            let mut next = Self {
                total: i128::from(total) + self.total,
                ..Self::default()
            };
            for (peer, change) in &self.sources {
                let held = count(store, &peer_key(peer)).await?.unwrap_or_default();
                next.sources.insert(peer.clone(), i128::from(held) + change);
            }
            if next.total >= 0 && next.sources.values().all(|&held| held >= 0) {
                return Ok(next);
            }
        }
        let mut next = Self::default();
        next.scan(store, P2PPendingDagKey::p2p_pending_dag_prefix())
            .await?;
        next.complete_sweep(store).await?;
        Ok(next)
    }

    /// Admission is checked on the final rows of this attempt. Maintenance
    /// never refuses to retire an obligation: evidence has its own retention
    /// limits and its full size reduces room for subsequent registrations.
    pub(super) async fn publish(
        self,
        txn: &mut BasicTxn,
        view: &Arc<PersistedView>,
        admitting: bool,
    ) -> Result<Option<Admission>> {
        if !self.rebuilt && self.sources.is_empty() {
            return Ok(None);
        }
        let store = txn.systemstore();
        let next = if self.rebuilt {
            self
        } else {
            let next = self.balances(&store).await?;
            if admitting {
                for (peer, growth) in &self.sources {
                    let held = next.sources.get(peer).copied().unwrap_or_default();
                    if *growth > 0 && held > i128::from(view.peer_limit) {
                        return Ok(Some(Admission::AtPeerCapacity));
                    }
                }
                if self.total > 0 && next.total > i128::from(view.total_limit) {
                    return Ok(Some(Admission::AtCapacity));
                }
            }
            next
        };
        if next.rebuilt {
            let mut rows = store
                .iterator(validated(PEERS.to_vec()).with_keys_only(true))
                .await?;
            let mut stale = Vec::new();
            let mut budget = Budget::new(1024);
            while let Some(row) = rows.next().await? {
                budget.spend(1).await;
                let peer = std::str::from_utf8(&row.key[PEERS.len()..]).ok();
                if !peer.is_some_and(|peer| next.sources.contains_key(peer)) {
                    stale.push(row.key);
                }
            }
            rows.close().await?;
            for key in stale {
                store.delete(&key).await?;
            }
        }
        let total = checked(next.total)?;
        store.set(TOTAL, &total.to_be_bytes()).await?;
        let mut sources = Vec::with_capacity(next.sources.len());
        for (peer, held) in next.sources {
            let held = checked(held)?;
            let key = peer_key(&peer);
            if held == 0 {
                store.delete(&key).await?;
            } else {
                store.set(&key, &held.to_be_bytes()).await?;
            }
            sources.push((peer, held));
        }
        drop(store);
        on_commit(txn, view.bytes_changed(total, sources, next.rebuilt))?;
        Ok(None)
    }
}

fn validated(prefix: Vec<u8>) -> IterOptions {
    IterOptions::new().with_prefix(prefix).with_validation(true)
}

fn checked(bytes: i128) -> Result<u64> {
    u64::try_from(bytes).map_err(|_| {
        datastore::Error::Engine(storage::corekv::Error::Other(
            "pending DAG byte balance is outside the supported range".into(),
        ))
    })
}

async fn count(store: &NamespaceView, key: &[u8]) -> Result<Option<u64>> {
    let Some(bytes) = store.get(key).await? else {
        return Ok(None);
    };
    let count = <[u8; 8]>::try_from(bytes.as_ref()).map_err(|_| {
        datastore::Error::Engine(storage::corekv::Error::Other(
            "invalid pending DAG byte counter; rebuild with a pending DAG sweep".into(),
        ))
    })?;
    Ok(Some(u64::from_be_bytes(count)))
}

fn peer_key(peer: &str) -> Vec<u8> {
    [PEERS, peer.as_bytes()].concat()
}

/// Scope::key starts with the byte length and the source. Evidence wraps
/// the old record. Unreadable and anonymous rows share the unknown bucket.
fn source<'a>(key: &'a [u8], value: &'a [u8]) -> &'a str {
    if let Some(scope) = key.strip_prefix(SCOPE_PREFIX) {
        return scope
            .iter()
            .position(|&b| b == b':')
            .and_then(|at| {
                let len = std::str::from_utf8(&scope[..at])
                    .ok()?
                    .parse::<usize>()
                    .ok()?;
                std::str::from_utf8(scope[at + 1..].get(..len)?).ok()
            })
            .unwrap_or_default();
    }
    meta::record_source(value, key.starts_with(b"/p2p/quarantined_dag/")).unwrap_or_default()
}
