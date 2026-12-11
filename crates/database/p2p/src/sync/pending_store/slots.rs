//! The durable cap: one slot per durable registration.
//!
//! The cap is `capacity` slot keys, `/p2p/pending_dag_slot/{index}`, each
//! holding the bytes of the root that occupies it. A root new to the store
//! claims a free slot in its registration transaction. It starts at a ticket
//! from `Db::allocate`, so concurrent registrations start at different slots
//! and do not meet, and probes onward; it finds the store full only after it
//! read every slot. Every slot read is validated, so a registration that saw
//! a slot free and another that took it never both commit: the engine re-runs
//! the loser, which sees the slot taken. A root that retires the older root
//! of its sender scope takes over that root's slot, and a discharged root
//! frees its slot in the transaction that deletes its record.
//!
//! A record written before slots existed holds none; there were at most the
//! old cap of them, and each leaves when its root merges or is quarantined.

use cid::Cid;
use datastore::NamespaceView;
use datastore::Result;
use storage::corekv::{IterOptions, Store};
use workers::Budget;

/// The counter tickets are allocated from.
const TICKET_KEY: &[u8] = b"/p2p/pending_dag_slot_ticket";

/// Where a registration starts probing for a free slot.
pub(super) async fn ticket<S>(systemstore: &S) -> Result<u64>
where
    S: Store + ?Sized,
{
    Ok(systemstore
        .allocate(TICKET_KEY, 1)
        .await
        .map_err(datastore::Error::Engine)?
        .start)
}

/// Claims a free slot for `root`, probing from `ticket`; `None` when every
/// one of the `capacity` slots is held.
pub(super) async fn claim(
    systemstore: &NamespaceView,
    root: &Cid,
    ticket: u64,
    capacity: usize,
) -> Result<Option<u64>> {
    let capacity = capacity.max(1) as u64;
    for probe in 0..capacity {
        let slot = ticket.wrapping_add(probe) % capacity;
        let key = key(slot);
        if systemstore.get(&key).await?.is_none() {
            systemstore.set(&key, &root.to_bytes()).await?;
            return Ok(Some(slot));
        }
    }
    Ok(None)
}

/// Hands `slot` to `root`.
pub(super) async fn assign(systemstore: &NamespaceView, slot: u64, root: &Cid) -> Result<()> {
    systemstore.set(&key(slot), &root.to_bytes()).await
}

/// Validates the slot that evidence names before a re-push can reuse it.
/// Repairs a missing marker only if the registration will use that slot.
pub(super) async fn validate_evidence_owner(
    systemstore: &NamespaceView,
    slot: u64,
    root: &Cid,
    restore_missing: bool,
) -> Result<()> {
    let key = key(slot);
    match systemstore.get(&key).await? {
        Some(owner) if owner.as_ref() != root.to_bytes().as_slice() => {
            Err(datastore::Error::Engine(storage::corekv::Error::Other(
                format!("quarantine slot {slot} for {root} is owned by another root"),
            )))
        }
        None if restore_missing => systemstore.set(&key, &root.to_bytes()).await,
        _ => Ok(()),
    }
}

/// Frees `slot` if `root` still holds it: a stale reference must never free a
/// slot another root has since taken.
pub(super) async fn free_if_owned(
    systemstore: &NamespaceView,
    slot: u64,
    root: &Cid,
) -> Result<()> {
    let key = key(slot);
    match systemstore.get(&key).await? {
        Some(owner) if owner.as_ref() == root.to_bytes().as_slice() => {
            systemstore.delete(&key).await
        }
        _ => Ok(()),
    }
}

fn key(slot: u64) -> Vec<u8> {
    format!("/p2p/pending_dag_slot/{slot}").into_bytes()
}

/// Every slot key's prefix.
const SLOT_PREFIX: &[u8] = b"/p2p/pending_dag_slot/";

/// The slot `root` holds, found by reading every slot: for a root whose own
/// records can no longer say which, as evidence this build cannot read. The
/// scan is validated, so a slot taken or freed meanwhile re-runs the caller.
pub(super) async fn owned_by(systemstore: &NamespaceView, root: &Cid) -> Result<Option<u64>> {
    let opts = IterOptions::new()
        .with_prefix(SLOT_PREFIX.to_vec())
        .with_validation(true);
    let mut iter = systemstore.iterator(opts).await?;
    let owner = root.to_bytes();
    let mut budget = Budget::new(1024);
    let mut found = None;
    while let Some(pair) = iter.next().await? {
        budget.spend(1).await;
        if pair.value.as_ref() == owner.as_slice() {
            found = pair
                .key
                .strip_prefix(SLOT_PREFIX)
                .and_then(|index| std::str::from_utf8(index).ok())
                .and_then(|index| index.parse().ok());
            break;
        }
    }
    iter.close().await?;
    Ok(found)
}
