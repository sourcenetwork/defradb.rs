//! Each announcing peer's share of the durable registrations.
//!
//! A peer's count, `/p2p/pending_dag_peer/{peer}` (`/p2p/pending_dag_peer`
//! for a record with no announcing peer), is how many records hold a charge
//! to it, and a charged record's `/p2p/pending_dag_charge/{root}` holds the
//! key of the count it is in. A root new to the store that retires none reads
//! its peer's count in its registration transaction, is refused at the share
//! and charged otherwise. The read is validated, so of two registrations of
//! one peer that read the same count only one commits: the engine re-runs the
//! other, which reads the count the first wrote. A root that retires the older
//! root of its sender scope takes over that root's charge, and a discharged
//! root gives its charge back in the transaction that deletes its record.
//!
//! A record written before shares existed holds no charge and is in no
//! count; each leaves when its root merges or is quarantined.

use cid::Cid;
use datastore::NamespaceView;
use datastore::Result;

const COUNT_KEY: &[u8] = b"/p2p/pending_dag_peer";
const CHARGE_PREFIX: &str = "/p2p/pending_dag_charge/";

/// How many records hold a charge to `source_peer`.
pub(super) async fn held(systemstore: &NamespaceView, source_peer: Option<&str>) -> Result<u64> {
    count(systemstore, &count_key(source_peer)).await
}

/// Charges `root` to `source_peer`, which `held` records hold a charge to.
pub(super) async fn charge(
    systemstore: &NamespaceView,
    root: &Cid,
    source_peer: Option<&str>,
    held: u64,
) -> Result<()> {
    let count = count_key(source_peer);
    systemstore
        .set(&count, &held.saturating_add(1).to_be_bytes())
        .await?;
    systemstore.set(&charge_key(root), &count).await
}

/// A recovery provider may differ from the peer that paid for this root.
/// A missing charge (legacy record) is distinct from an anonymous payer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Charge {
    Source,
    Other(Option<String>),
    Uncharged,
}

pub(super) async fn charge_of(
    systemstore: &NamespaceView,
    root: &Cid,
    source: Option<&str>,
) -> Result<Charge> {
    let Some(key) = systemstore.get(&charge_key(root)).await? else {
        return Ok(Charge::Uncharged);
    };
    let payer = if key.as_ref() == COUNT_KEY {
        None
    } else {
        let Some(peer) = key
            .strip_prefix(COUNT_KEY)
            .and_then(|tail| tail.strip_prefix(b"/"))
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
        else {
            tracing::warn!(%root, "Ignoring an unreadable pending DAG charge");
            return Ok(Charge::Uncharged);
        };
        Some(peer)
    };
    Ok(if payer == source {
        Charge::Source
    } else {
        Charge::Other(payer.map(str::to_owned))
    })
}

/// Hands the charge `older` holds, if any, to `root`.
pub(super) async fn hand_over(systemstore: &NamespaceView, older: &Cid, root: &Cid) -> Result<()> {
    let key = charge_key(older);
    let Some(count) = systemstore.get(&key).await? else {
        return Ok(());
    };
    systemstore.delete(&key).await?;
    systemstore.set(&charge_key(root), &count).await
}

/// Gives the charge `root` holds, if any, back to its count.
pub(super) async fn give_back(systemstore: &NamespaceView, root: &Cid) -> Result<()> {
    let key = charge_key(root);
    let Some(count_key) = systemstore.get(&key).await? else {
        return Ok(());
    };
    systemstore.delete(&key).await?;
    match count(systemstore, &count_key).await? {
        0 | 1 => systemstore.delete(&count_key).await,
        held => systemstore.set(&count_key, &(held - 1).to_be_bytes()).await,
    }
}

async fn count(systemstore: &NamespaceView, key: &[u8]) -> Result<u64> {
    Ok(systemstore
        .get(key)
        .await?
        .and_then(|bytes| <[u8; 8]>::try_from(bytes.as_ref()).ok())
        .map_or(0, u64::from_be_bytes))
}

fn count_key(source_peer: Option<&str>) -> Vec<u8> {
    let mut key = COUNT_KEY.to_vec();
    if let Some(peer) = source_peer {
        key.push(b'/');
        key.extend_from_slice(peer.as_bytes());
    }
    key
}

fn charge_key(root: &Cid) -> Vec<u8> {
    format!("{CHARGE_PREFIX}{root}").into_bytes()
}
