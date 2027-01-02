//! Replicator registry for tracking authorized peers per collection.
//!
//! Uses string-based peer IDs, so the registry does not depend on the transport's peer ID type.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use kovan::Atom;

use crate::replicator::ReplicatorInfo;

/// The most removal tombstones the registry keeps.
///
/// A tombstone is the watermark a removal leaves behind, and peer IDs reach it
/// from outside: removing a peer that never replicated still records one,
/// unless the removal is at incarnation 0, whose watermark refuses nothing.
/// The bound keeps that history from growing with every peer an operator
/// removes; past it the oldest watermark is dropped. An add of that peer
/// committed before its removal and applied after the drop then restores it
/// live, though its stored row is gone, until the next change or restart. The
/// peers map itself stays, so a peer this process replicates to keeps its
/// watermark however many others are removed.
const MAX_REMOVAL_TOMBSTONES: usize = 4096;

#[derive(Clone, Debug)]
struct VersionedReplicator {
    generation: u64,
    info: ReplicatorInfo,
}

/// A peer a removal took out, and the order that removal was recorded in.
#[derive(Clone, Copy, Debug)]
struct Tombstone {
    /// Insertion order, so the oldest one is the one evicted.
    sequence: u64,
    generation: u64,
}

/// The live replicators and, for each peer a durable removal took out, the
/// incarnation of that removal: the watermark an older snapshot must not pass.
#[derive(Clone, Debug, Default)]
struct Replicators {
    peers: BTreeMap<String, VersionedReplicator>,
    /// One entry per peer fully removed at a known incarnation, dropped when a
    /// newer snapshot restores the peer and evicted oldest-first past
    /// `MAX_REMOVAL_TOMBSTONES`.
    removed_at: BTreeMap<String, Tombstone>,
    /// The next tombstone's insertion order.
    next_tombstone: u64,
}

impl Replicators {
    /// The newest incarnation applied for `peer_id`, live or removed.
    fn watermark(&self, peer_id: &str) -> Option<u64> {
        let live = self.peers.get(peer_id).map(|stored| stored.generation);
        let removed = self
            .removed_at
            .get(peer_id)
            .map(|removed| removed.generation);
        live.max(removed)
    }

    /// Whether a snapshot from `generation` is older than one already applied.
    fn is_stale(&self, peer_id: &str, generation: u64) -> bool {
        self.watermark(peer_id)
            .is_some_and(|applied| applied > generation)
    }

    /// Remember `generation` as the watermark of `peer_id`, evicting the
    /// oldest tombstone when the bound is reached. Returns whether one went.
    fn record_removal(&mut self, peer_id: &str, generation: u64) -> bool {
        self.next_tombstone = self.next_tombstone.wrapping_add(1);
        self.removed_at.insert(
            peer_id.to_owned(),
            Tombstone {
                sequence: self.next_tombstone,
                generation,
            },
        );
        if self.removed_at.len() <= MAX_REMOVAL_TOMBSTONES {
            return false;
        }
        let oldest = self
            .removed_at
            .iter()
            .min_by_key(|(_, tombstone)| tombstone.sequence)
            .map(|(peer_id, _)| peer_id.clone());
        oldest.is_some_and(|peer_id| self.removed_at.remove(&peer_id).is_some())
    }
}

/// The registry's answer to a fenced snapshot.
#[derive(Clone, Debug, PartialEq)]
pub enum FencedUpdate {
    /// A snapshot older than one already applied: nothing changed.
    Superseded,
    /// The snapshot applied. The record it displaced, when the peer had one,
    /// is taken from the same update that replaced it, so a caller cleaning up
    /// after that update never reads a newer entry.
    Applied(Option<ReplicatorInfo>),
}

impl FencedUpdate {
    /// Whether the snapshot applied.
    pub fn is_applied(&self) -> bool {
        matches!(self, Self::Applied(_))
    }

    /// The record the applied snapshot displaced, if the peer had one.
    pub fn displaced(&self) -> Option<&ReplicatorInfo> {
        match self {
            Self::Applied(displaced) => displaced.as_ref(),
            Self::Superseded => None,
        }
    }

    /// The record the applied snapshot displaced, taken by value.
    pub fn into_displaced(self) -> Option<ReplicatorInfo> {
        match self {
            Self::Applied(displaced) => displaced,
            Self::Superseded => None,
        }
    }
}

/// Tracks which peers are authorized replicators for which collections.
///
/// This is the fast-path access check used by Go DefraDB. Replicators
/// automatically have access to all blocks in their subscribed collections.
///
/// Peer IDs are stored as strings, without coupling to the transport.
///
/// Reads take a snapshot; writes rebuild the maps under RCU, which keeps every
/// per-peer read-modify-write atomic. Writes are admin operations, so the copy
/// per write is not on any hot path; the removal tombstones they also copy are
/// bounded by `MAX_REMOVAL_TOMBSTONES`.
#[derive(Debug, Default)]
pub struct ReplicatorRegistry {
    /// Map of peer ID string -> persisted replicator metadata.
    replicators: Atom<Replicators>,
    /// Removal tombstones dropped to stay under `MAX_REMOVAL_TOMBSTONES`.
    removal_tombstones_evicted: AtomicU64,
}

impl ReplicatorRegistry {
    /// Removal tombstones dropped so far to keep the watermark history bounded.
    pub fn removal_tombstones_evicted(&self) -> u64 {
        self.removal_tombstones_evicted.load(Ordering::Relaxed)
    }
}

/// Store a peer's record, keeping it when its collection list is empty.
///
/// Go keeps a replicator added before any collection existed: it is stored
/// with no collection IDs, listed, and restored on start (#2702). It is a
/// replicator of nothing, so it grants no access and receives no pushes.
/// Only removing a peer's last collection deletes its entry, as in Go's
/// `deleteReplicator` (internal/db/p2p/replicator.go).
fn store_info(replicators: &mut Replicators, info: ReplicatorInfo) {
    let peer_id = info.peer_id_str().to_string();
    let generation = replicators
        .peers
        .get(&peer_id)
        .map(|stored| stored.generation)
        .unwrap_or(0);
    replicators
        .peers
        .insert(peer_id, VersionedReplicator { generation, info });
}

impl ReplicatorRegistry {
    /// Create a new empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a peer as a replicator for a collection.
    pub fn add_replicator(&self, collection_id: &str, peer_id: &str) {
        self.replicators.rcu(|current| {
            let mut replicators = current.clone();
            let stored = replicators
                .peers
                .entry(peer_id.to_string())
                .or_insert_with(|| VersionedReplicator {
                    generation: 0,
                    info: ReplicatorInfo::from_raw(peer_id.to_string(), Vec::new(), Vec::new()),
                });
            let info = &mut stored.info;
            if !info.collections.iter().any(|id| id == collection_id) {
                info.collections.push(collection_id.to_string());
            }
            replicators
        });
    }

    /// Replace the full set of collections replicated by a peer. An empty
    /// list keeps the peer's entry with no collections; it does not remove it.
    pub fn set_peer_collections(&self, peer_id: &str, collections: &[String]) {
        if peer_id.is_empty() {
            return;
        }
        self.replicators.rcu(|current| {
            let mut info =
                ReplicatorInfo::from_raw(peer_id.to_string(), collections.to_vec(), Vec::new());
            if let Some(existing) = current.peers.get(peer_id) {
                info.addresses = existing.info.addresses.clone();
                info.status = existing.info.status;
                info.last_status_change = existing.info.last_status_change;
            }
            let mut replicators = current.clone();
            store_info(&mut replicators, info);
            replicators
        });
    }

    /// Replace a peer's metadata while preserving its existing status and
    /// status-change time. An empty collection list does not remove the peer.
    pub fn set_replicator_info(&self, info: ReplicatorInfo) {
        if info.peer_id_str().is_empty() {
            return;
        }
        self.replicators.rcu(|current| {
            let mut info = info.clone();
            if let Some(existing) = current.peers.get(info.peer_id_str()) {
                info.status = existing.info.status;
                info.last_status_change = existing.info.last_status_change;
            }
            let mut replicators = current.clone();
            store_info(&mut replicators, info);
            replicators
        });
    }

    /// Replace a peer's record with a durable snapshot from `generation`.
    ///
    /// Peerstore mutations allocate a new incarnation before they commit. The
    /// registry keeps the newest applied incarnation, also for a peer a removal
    /// took out, so an older add or remove finishing later cannot overwrite the
    /// state the newer transaction wrote.
    pub fn set_replicator_info_at(&self, info: ReplicatorInfo, generation: u64) -> FencedUpdate {
        if info.peer_id_str().is_empty() {
            return FencedUpdate::Superseded;
        }
        let peer_id = info.peer_id_str().to_string();
        let mut outcome = FencedUpdate::Superseded;
        self.replicators.rcu(|current| {
            if current.is_stale(&peer_id, generation) {
                outcome = FencedUpdate::Superseded;
                return current.clone();
            }
            let mut info = info.clone();
            let displaced = current.peers.get(&peer_id).map(|existing| {
                info.status = existing.info.status;
                info.last_status_change = existing.info.last_status_change;
                existing.info.clone()
            });
            let mut replicators = current.clone();
            replicators.removed_at.remove(&peer_id);
            replicators
                .peers
                .insert(peer_id.clone(), VersionedReplicator { generation, info });
            outcome = FencedUpdate::Applied(displaced);
            replicators
        });
        outcome
    }

    /// Remove a peer only if no newer durable mutation has already applied,
    /// and remember `generation` so an older snapshot cannot restore it.
    pub fn remove_peer_at(&self, peer_id: &str, generation: u64) -> FencedUpdate {
        let mut outcome = FencedUpdate::Superseded;
        let mut evicted = 0;
        self.replicators.rcu(|current| {
            if current.is_stale(peer_id, generation) {
                outcome = FencedUpdate::Superseded;
                return current.clone();
            }
            let mut replicators = current.clone();
            let displaced = replicators.peers.remove(peer_id).map(|stored| stored.info);
            // A watermark of 0 refuses no snapshot, so recording one would
            // only evict a watermark that does. Assigned, not added: a lost
            // CAS runs this closure again.
            evicted = if generation == 0 {
                0
            } else {
                usize::from(replicators.record_removal(peer_id, generation))
            };
            outcome = FencedUpdate::Applied(displaced);
            replicators
        });
        if evicted > 0 {
            self.removal_tombstones_evicted
                .fetch_add(evicted as u64, Ordering::Relaxed);
        }
        outcome
    }

    /// Remove a peer as a replicator for a collection.
    pub fn remove_replicator(&self, collection_id: &str, peer_id: &str) {
        self.remove_peer_collections(peer_id, std::slice::from_ref(&collection_id.to_string()));
    }

    /// Remove a peer from all collections.
    pub fn remove_peer(&self, peer_id: &str) {
        self.replicators.rcu(|current| {
            let mut replicators = current.clone();
            replicators.peers.remove(peer_id);
            replicators
        });
    }

    /// Remove a peer from specific collections. Returns true if the peer no
    /// longer replicates any collections afterwards.
    pub fn remove_peer_collections(&self, peer_id: &str, collections: &[String]) -> bool {
        let mut fully_removed = true;
        self.replicators.rcu(|current| {
            let mut replicators = current.clone();
            fully_removed = match replicators.peers.get_mut(peer_id) {
                None => true,
                Some(stored) => {
                    let info = &mut stored.info;
                    for collection_id in collections {
                        info.remove_collection(collection_id);
                    }
                    info.collections.is_empty()
                }
            };
            if fully_removed {
                replicators.peers.remove(peer_id);
            }
            replicators
        });
        fully_removed
    }

    /// Whether the live record for `peer_id` is at least `generation` and still
    /// names `collection_id`.
    ///
    /// A subscription an add made is only its own while the registry still
    /// holds that add's record: a newer removal that applied means the record
    /// is newer and may no longer name the collection.
    pub fn names_collection_at(&self, collection_id: &str, peer_id: &str, generation: u64) -> bool {
        let replicators = self.replicators.load();
        let Some(stored) = replicators.peers.get(peer_id) else {
            return false;
        };
        stored.generation >= generation
            && stored.info.collections.iter().any(|id| id == collection_id)
    }

    /// Check if a peer is a replicator for a collection.
    pub fn is_replicator(&self, collection_id: &str, peer_id: &str) -> bool {
        self.replicators
            .load()
            .peers
            .get(peer_id)
            .map(|stored| stored.info.collections.iter().any(|id| id == collection_id))
            .unwrap_or(false)
    }

    /// Check if a peer has a filter for a collection it replicates.
    pub fn is_filtered_replicator(&self, collection_id: &str, peer_id: &str) -> bool {
        self.replicators
            .load()
            .peers
            .get(peer_id)
            .map(|stored| stored.info.is_filtered_for_collection(collection_id))
            .unwrap_or(false)
    }

    /// Whether a peer replicates all of a collection. One load answers both
    /// halves: between two, a removed filter would pass for no filter.
    pub fn is_full_replicator(&self, collection_id: &str, peer_id: &str) -> bool {
        self.replicators
            .load()
            .peers
            .get(peer_id)
            .is_some_and(|stored| {
                stored.info.collections.iter().any(|id| id == collection_id)
                    && !stored.info.is_filtered_for_collection(collection_id)
            })
    }

    /// Check if a peer is a replicator for any collection. A peer kept with
    /// no collections is not.
    pub fn is_any_replicator(&self, peer_id: &str) -> bool {
        self.replicators
            .load()
            .peers
            .get(peer_id)
            .is_some_and(|stored| !stored.info.collections.is_empty())
    }

    /// Get all replicator peer ID strings for a collection.
    pub fn get_replicators(&self, collection_id: &str) -> Vec<String> {
        self.replicators
            .load()
            .peers
            .iter()
            .filter(|(_, stored)| stored.info.collections.iter().any(|id| id == collection_id))
            .map(|(peer_id, _)| peer_id.clone())
            .collect()
    }

    /// Get all collections a peer is replicating.
    pub fn get_collections(&self, peer_id: &str) -> Vec<String> {
        self.replicators
            .load()
            .peers
            .get(peer_id)
            .map(|stored| stored.info.collections.clone())
            .unwrap_or_default()
    }

    /// Get all registered replicators as ReplicatorInfo.
    pub fn list_replicator_info(&self) -> Vec<ReplicatorInfo> {
        self.replicators
            .load()
            .peers
            .values()
            .map(|stored| stored.info.clone())
            .collect()
    }

    /// Load replicators from ReplicatorInfo records.
    ///
    /// Existing state is cleared before loading. Accepts any peer ID format
    /// since we store as strings. A record with no
    /// collections is loaded and listed, as Go restores it.
    pub fn load_from_infos(&self, infos: &[ReplicatorInfo]) -> (usize, usize) {
        let mut replicators = Replicators::default();
        let mut loaded = 0;
        let mut skipped = 0;

        for info in infos {
            let peer_id_str = info.peer_id_str();
            if peer_id_str.is_empty() {
                tracing::warn!(
                    collections = ?info.collections,
                    "Skipping replicator with empty peer ID during load"
                );
                skipped += 1;
                continue;
            }

            replicators.peers.insert(
                peer_id_str.to_string(),
                VersionedReplicator {
                    generation: 0,
                    info: info.clone(),
                },
            );
            loaded += 1;
        }

        self.replicators.store(replicators);
        (loaded, skipped)
    }

    /// Get replicator info for a specific peer.
    pub fn get_replicator_info(&self, peer_id: &str) -> Option<ReplicatorInfo> {
        self.replicators
            .load()
            .peers
            .get(peer_id)
            .map(|stored| stored.info.clone())
    }

    /// Get all unique peer ID strings that are replicators.
    pub fn get_all_peer_ids(&self) -> Vec<String> {
        self.replicators.load().peers.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::replicator::{ReplicationFilter, ReplicationFilters};

    fn random_peer_id() -> String {
        static NEXT_PEER_ID: AtomicU64 = AtomicU64::new(0);
        format!("test-peer-{}", NEXT_PEER_ID.fetch_add(1, Ordering::Relaxed))
    }

    #[test]
    fn replacing_replicator_keeps_status_timestamp() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let mut first = ReplicatorInfo::from_raw(peer.clone(), vec!["users".into()], vec![]);
        first.status = crate::replicator::ReplicatorStatus::Inactive;
        first.last_status_change = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        registry.set_replicator_info(first.clone());

        let mut update = ReplicatorInfo::from_raw(peer.clone(), vec!["posts".into()], vec![]);
        update.last_status_change = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        registry.set_replicator_info(update);

        let stored = registry.get_replicator_info(&peer).unwrap();
        assert_eq!(stored.collections, ["posts"]);
        assert_eq!(stored.last_status_change, first.last_status_change);
        assert_eq!(stored.status, first.status);
    }

    #[test]
    fn replacing_a_fenced_snapshot_keeps_status_timestamp() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let mut first = ReplicatorInfo::from_raw(peer.clone(), vec!["users".into()], vec![]);
        first.status = crate::replicator::ReplicatorStatus::Inactive;
        first.last_status_change = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        assert!(registry
            .set_replicator_info_at(first.clone(), 1)
            .is_applied());

        let mut update = ReplicatorInfo::from_raw(peer.clone(), vec!["posts".into()], vec![]);
        update.last_status_change = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        assert!(registry.set_replicator_info_at(update, 2).is_applied());

        let stored = registry.get_replicator_info(&peer).unwrap();
        assert_eq!(stored.collections, ["posts"]);
        assert_eq!(stored.last_status_change, first.last_status_change);
        assert_eq!(stored.status, first.status);
    }

    #[test]
    fn test_replicator_registry_add_remove() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        registry.add_replicator("users", &peer);
        assert!(registry.is_replicator("users", &peer));
        assert!(!registry.is_replicator("posts", &peer));

        registry.remove_replicator("users", &peer);
        assert!(!registry.is_replicator("users", &peer));
    }

    #[test]
    fn test_replicator_registry_multiple_collections() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        registry.add_replicator("users", &peer);
        registry.add_replicator("posts", &peer);

        assert!(registry.is_replicator("users", &peer));
        assert!(registry.is_replicator("posts", &peer));
        assert!(registry.is_any_replicator(&peer));

        let collections = registry.get_collections(&peer);
        assert_eq!(collections.len(), 2);
    }

    #[test]
    fn test_replicator_registry_remove_peer() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        registry.add_replicator("users", &peer);
        registry.add_replicator("posts", &peer);

        registry.remove_peer(&peer);

        assert!(!registry.is_replicator("users", &peer));
        assert!(!registry.is_replicator("posts", &peer));
        assert!(!registry.is_any_replicator(&peer));
    }

    #[test]
    fn test_replicator_registry_add_same_peer_twice() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        registry.add_replicator("users", &peer);
        registry.add_replicator("users", &peer);

        let replicators = registry.get_replicators("users");
        assert_eq!(replicators.len(), 1);
        assert!(replicators.contains(&peer));
    }

    #[test]
    fn test_replicator_registry_remove_nonexistent() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        registry.remove_replicator("nonexistent", &peer);

        let other_peer = random_peer_id();
        registry.add_replicator("users", &other_peer);
        registry.remove_replicator("users", &peer);

        assert!(registry.is_replicator("users", &other_peer));
    }

    #[test]
    fn test_replicator_registry_concurrent_modifications() {
        use std::thread;

        let registry = std::sync::Arc::new(ReplicatorRegistry::new());
        let mut handles = vec![];

        for i in 0..10 {
            let registry_clone = std::sync::Arc::clone(&registry);
            let handle = thread::spawn(move || {
                let peer = random_peer_id();
                let collection = format!("collection_{}", i % 3);

                registry_clone.add_replicator(&collection, &peer);
                assert!(registry_clone.is_any_replicator(&peer));

                if i % 2 == 0 {
                    registry_clone.remove_replicator(&collection, &peer);
                }
            });
            handles.push(handle);
        }

        for handle in handles {
            handle.join().expect("Thread panicked");
        }

        let _ = registry.get_replicators("collection_0");
        let _ = registry.get_replicators("collection_1");
        let _ = registry.get_replicators("collection_2");
    }

    #[test]
    fn test_replicator_registry_list_replicator_info() {
        let registry = ReplicatorRegistry::new();
        let peer1 = random_peer_id();
        let peer2 = random_peer_id();

        registry.add_replicator("users", &peer1);
        registry.add_replicator("posts", &peer1);
        registry.add_replicator("users", &peer2);

        let infos = registry.list_replicator_info();
        assert_eq!(infos.len(), 2);

        let peer1_info = infos.iter().find(|i| i.peer_id_str() == peer1).unwrap();
        assert_eq!(peer1_info.collections.len(), 2);
        assert!(peer1_info.collections.contains(&"users".to_string()));
        assert!(peer1_info.collections.contains(&"posts".to_string()));

        let peer2_info = infos.iter().find(|i| i.peer_id_str() == peer2).unwrap();
        assert_eq!(peer2_info.collections.len(), 1);
        assert!(peer2_info.collections.contains(&"users".to_string()));
    }

    #[test]
    fn test_replicator_registry_load_from_infos() {
        let registry = ReplicatorRegistry::new();
        let peer1 = random_peer_id();
        let peer2 = random_peer_id();

        let infos = vec![
            ReplicatorInfo::from_raw(
                peer1.clone(),
                vec!["users".to_string(), "posts".to_string()],
                vec![],
            ),
            ReplicatorInfo::from_raw(peer2.clone(), vec!["comments".to_string()], vec![]),
        ];

        let (loaded, skipped) = registry.load_from_infos(&infos);
        assert_eq!(loaded, 2);
        assert_eq!(skipped, 0);

        assert!(registry.is_replicator("users", &peer1));
        assert!(registry.is_replicator("posts", &peer1));
        assert!(!registry.is_replicator("comments", &peer1));

        assert!(registry.is_replicator("comments", &peer2));
        assert!(!registry.is_replicator("users", &peer2));
    }

    #[test]
    fn test_replicator_registry_load_clears_existing() {
        let registry = ReplicatorRegistry::new();
        let peer1 = random_peer_id();
        let peer2 = random_peer_id();

        registry.add_replicator("users", &peer1);
        assert!(registry.is_replicator("users", &peer1));

        let infos = vec![ReplicatorInfo::from_raw(
            peer2.clone(),
            vec!["comments".to_string()],
            vec![],
        )];
        let (loaded, skipped) = registry.load_from_infos(&infos);
        assert_eq!(loaded, 1);
        assert_eq!(skipped, 0);

        assert!(!registry.is_replicator("users", &peer1));
        assert!(!registry.is_any_replicator(&peer1));

        assert!(registry.is_replicator("comments", &peer2));
    }

    #[test]
    fn test_replicator_registry_get_replicator_info() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        assert!(registry.get_replicator_info(&peer).is_none());

        registry.add_replicator("users", &peer);
        registry.add_replicator("posts", &peer);

        assert!(registry.is_full_replicator("users", &peer));
        assert!(!registry.is_full_replicator("comments", &peer));
        assert!(!registry.is_full_replicator("users", &random_peer_id()));

        let info = registry.get_replicator_info(&peer).unwrap();
        assert_eq!(info.peer_id_str(), peer);
        assert_eq!(info.collections.len(), 2);
        assert!(info.collections.contains(&"users".to_string()));
        assert!(info.collections.contains(&"posts".to_string()));
    }

    #[test]
    fn test_replicator_registry_preserves_filters() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let mut filters = ReplicationFilters::new();
        filters.insert(
            "users".to_string(),
            ReplicationFilter::new("agent_did", serde_json::json!("did:key:z6M")),
        );

        registry.set_replicator_info(ReplicatorInfo::from_raw_with_filters(
            peer.clone(),
            vec!["users".to_string(), "posts".to_string()],
            vec![],
            filters.clone(),
        ));

        assert!(registry.is_replicator("users", &peer));
        assert!(registry.is_filtered_replicator("users", &peer));
        assert!(!registry.is_filtered_replicator("posts", &peer));
        assert!(!registry.is_full_replicator("users", &peer));

        let info = registry.get_replicator_info(&peer).unwrap();
        assert_eq!(info.filters, filters);

        registry.remove_replicator("users", &peer);
        let info = registry.get_replicator_info(&peer).unwrap();
        assert!(info.filters.is_empty());
        assert!(registry.is_replicator("posts", &peer));
    }

    // A peer that takes filtered articles and their chunks.
    fn articles_with_chunks(peer: &str) -> ReplicatorInfo {
        let filters = ReplicationFilters::from([(
            "articles".to_string(),
            ReplicationFilter::eq("kind", serde_json::json!("public")),
        )]);
        ReplicatorInfo::from_raw_with_filters(
            peer.to_string(),
            vec!["articles".to_string(), "chunks".to_string()],
            vec![],
            filters,
        )
        .with_chunk_sources([("chunks".to_string(), "articles".to_string())])
    }

    #[test]
    fn removing_a_filtered_parent_removes_its_chunks_too() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let mut info = articles_with_chunks(&peer);
        info.collections.push("users".to_string());
        registry.set_replicator_info(info);

        registry.remove_replicator("articles", &peer);

        assert!(!registry.is_replicator("chunks", &peer));
        let info = registry.get_replicator_info(&peer).unwrap();
        assert_eq!(info.collections, vec!["users".to_string()]);
        assert!(info.filters.is_empty());
        assert!(info.chunk_sources.is_empty());
    }

    #[test]
    fn removing_a_chunk_collection_drops_its_source() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        registry.set_replicator_info(articles_with_chunks(&peer));

        registry.remove_replicator("chunks", &peer);

        let info = registry.get_replicator_info(&peer).unwrap();
        assert!(info.chunk_sources.is_empty());
        assert!(registry.is_filtered_replicator("articles", &peer));
    }

    #[test]
    fn test_remove_peer_collections_by_name_vs_cid() {
        // The push registry is keyed by collection CID. Removing by the collection
        // NAME must NOT clear the peer (it never matches the stored CID) — this is
        // exactly the divergence the adapter's name->CID resolution fixes. Removing
        // by the CID does clear the peer. Regression guard for #1038.
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let cid = "bafyCollectionCID".to_string();
        let name = "AgentDoc".to_string();

        registry.add_replicator(&cid, &peer);
        assert!(registry.is_replicator(&cid, &peer));

        // Buggy path: caller passed the NAME -> no match -> peer stays in push list.
        let fully_removed = registry.remove_peer_collections(&peer, &[name]);
        assert!(!fully_removed);
        assert!(registry.is_replicator(&cid, &peer));
        assert!(registry.get_replicators(&cid).contains(&peer));

        // Fixed path: caller passed the resolved CID -> peer removed from push list.
        let fully_removed = registry.remove_peer_collections(&peer, std::slice::from_ref(&cid));
        assert!(fully_removed);
        assert!(!registry.is_replicator(&cid, &peer));
        assert!(registry.get_replicators(&cid).is_empty());
    }

    #[test]
    fn test_replicator_registry_get_all_peer_ids() {
        let registry = ReplicatorRegistry::new();
        let peer1 = random_peer_id();
        let peer2 = random_peer_id();
        let peer3 = random_peer_id();

        registry.add_replicator("users", &peer1);
        registry.add_replicator("users", &peer2);
        registry.add_replicator("posts", &peer2);
        registry.add_replicator("comments", &peer3);

        let peer_ids = registry.get_all_peer_ids();
        assert_eq!(peer_ids.len(), 3);
        assert!(peer_ids.contains(&peer1));
        assert!(peer_ids.contains(&peer2));
        assert!(peer_ids.contains(&peer3));
    }

    #[test]
    fn test_replicator_registry_load_accepts_hex_peer_ids() {
        let registry = ReplicatorRegistry::new();

        let infos = vec![
            ReplicatorInfo::from_raw(
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".to_string(),
                vec!["users".to_string()],
                vec![],
            ),
            ReplicatorInfo::from_raw(
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c".to_string(),
                vec!["posts".to_string()],
                vec![],
            ),
        ];

        let (loaded, skipped) = registry.load_from_infos(&infos);
        assert_eq!(loaded, 2);
        assert_eq!(skipped, 0);

        assert!(registry.is_replicator(
            "users",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        ));
        assert!(registry.is_replicator(
            "posts",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        ));
    }

    #[test]
    fn test_replicator_registry_load_empty_collections() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        let infos = vec![ReplicatorInfo::from_raw(peer.clone(), vec![], vec![])];

        let (loaded, skipped) = registry.load_from_infos(&infos);
        assert_eq!(loaded, 1);
        assert_eq!(skipped, 0);

        // Go restores a stored replicator with no collections and lists it
        // (#2702); it is still not a replicator of anything.
        assert_eq!(registry.get_all_peer_ids(), vec![peer.clone()]);
        assert_eq!(registry.list_replicator_info().len(), 1);
        assert!(!registry.is_any_replicator(&peer));
        assert!(!registry.is_replicator("users", &peer));
    }

    #[test]
    fn a_replicator_with_no_collections_is_listed_and_grants_nothing() {
        let registry = ReplicatorRegistry::new();
        let set_info = random_peer_id();
        let set_collections = random_peer_id();

        registry.set_replicator_info(ReplicatorInfo::from_raw(set_info.clone(), vec![], vec![]));
        registry.set_peer_collections(&set_collections, &[]);

        let mut listed: Vec<String> = registry
            .list_replicator_info()
            .iter()
            .map(|info| info.peer_id_str().to_string())
            .collect();
        listed.sort();
        let mut expected = vec![set_info.clone(), set_collections.clone()];
        expected.sort();
        assert_eq!(listed, expected, "an empty replicator is listed, as in Go");

        for peer in [&set_info, &set_collections] {
            assert!(registry.get_replicator_info(peer).is_some());
            assert!(registry.get_collections(peer).is_empty());
            assert!(!registry.is_any_replicator(peer));
            assert!(!registry.is_replicator("users", peer));
            assert!(!registry.is_filtered_replicator("users", peer));
        }
        assert!(registry.get_replicators("users").is_empty());
    }

    #[test]
    fn removing_the_last_collection_still_drops_the_entry() {
        // Go deletes a replicator once its last collection is removed
        // (internal/db/p2p/replicator.go deleteReplicator).
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();

        registry.add_replicator("users", &peer);
        assert!(registry.remove_peer_collections(&peer, &["users".to_string()]));
        assert!(registry.get_replicator_info(&peer).is_none());
        assert!(registry.list_replicator_info().is_empty());

        registry.set_peer_collections(&peer, &[]);
        assert!(registry.remove_peer_collections(&peer, &[]));
        assert!(registry.get_replicator_info(&peer).is_none());
    }

    #[test]
    fn a_stale_replicator_snapshot_cannot_overwrite_a_newer_one() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let users = ReplicatorInfo::from_raw(peer.clone(), vec!["users".into()], vec![]);
        let users_and_posts =
            ReplicatorInfo::from_raw(peer.clone(), vec!["users".into(), "posts".into()], vec![]);

        assert!(registry
            .set_replicator_info_at(users_and_posts.clone(), 8)
            .is_applied());
        assert!(!registry.set_replicator_info_at(users, 7).is_applied());
        assert_eq!(registry.get_replicator_info(&peer), Some(users_and_posts));

        assert!(!registry.remove_peer_at(&peer, 7).is_applied());
        assert!(registry.get_replicator_info(&peer).is_some());
        assert!(registry.remove_peer_at(&peer, 9).is_applied());
        assert!(registry.get_replicator_info(&peer).is_none());
    }

    #[test]
    fn an_add_older_than_a_full_removal_does_not_restore_the_peer() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let users = ReplicatorInfo::from_raw(peer.clone(), vec!["users".into()], vec![]);

        assert!(registry
            .set_replicator_info_at(users.clone(), 7)
            .is_applied());
        assert!(registry.remove_peer_at(&peer, 9).is_applied());
        assert!(
            !registry
                .set_replicator_info_at(users.clone(), 8)
                .is_applied(),
            "the add from generation 8 restored a replicator the removal at 9 deleted"
        );
        assert!(registry.get_replicator_info(&peer).is_none());
        assert!(!registry.remove_peer_at(&peer, 8).is_applied());

        assert!(registry
            .set_replicator_info_at(users.clone(), 10)
            .is_applied());
        assert_eq!(registry.get_replicator_info(&peer), Some(users));
    }

    /// A removal history that grows with the peers an operator removes, not
    /// with the peers this process replicates to, is bounded: past the cap the
    /// oldest watermark goes, which only a snapshot older than the oldest
    /// removal could have needed.
    #[test]
    fn removal_tombstones_are_bounded_and_drop_the_oldest() {
        let registry = ReplicatorRegistry::new();
        let first = random_peer_id();

        assert!(registry.remove_peer_at(&first, 5).is_applied());
        assert_eq!(registry.removal_tombstones_evicted(), 0);
        assert!(!registry
            .set_replicator_info_at(
                ReplicatorInfo::from_raw(first.clone(), vec!["users".into()], vec![]),
                4,
            )
            .is_applied());

        for index in 0..MAX_REMOVAL_TOMBSTONES {
            let peer = format!("absent-peer-{index}");
            assert!(registry
                .remove_peer_at(&peer, index as u64 + 10)
                .is_applied());
        }

        let evicted = registry.removal_tombstones_evicted();
        assert!(evicted >= 1, "the oldest tombstone is evicted at the bound");
        // The oldest watermark went, so only its own staleness is forgotten;
        // every newer removal still refuses an older snapshot.
        let newest = format!("absent-peer-{}", MAX_REMOVAL_TOMBSTONES - 1);
        assert!(!registry
            .set_replicator_info_at(
                ReplicatorInfo::from_raw(newest, vec!["users".into()], vec![]),
                1,
            )
            .is_applied());
        let live = random_peer_id();
        assert!(registry
            .set_replicator_info_at(
                ReplicatorInfo::from_raw(live.clone(), vec!["users".into()], vec![]),
                2,
            )
            .is_applied());
        assert!(registry.is_replicator("users", &live));
    }

    /// Removals at incarnation 0, which a partial removal of a peer with no
    /// stored row reports, refuse nothing, so they must not push a real
    /// watermark out of the bound and let a delayed add restore its peer.
    #[test]
    fn removals_at_generation_zero_do_not_evict_a_watermark() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let users = ReplicatorInfo::from_raw(peer.clone(), vec!["users".into()], vec![]);

        assert!(registry
            .set_replicator_info_at(users.clone(), 10)
            .is_applied());
        assert!(registry.remove_peer_at(&peer, 11).is_applied());
        for index in 0..MAX_REMOVAL_TOMBSTONES {
            assert!(registry
                .remove_peer_at(&format!("absent-{index}"), 0)
                .is_applied());
        }

        assert!(
            !registry.set_replicator_info_at(users, 10).is_applied(),
            "a delayed add at 10 restored a peer removed at 11"
        );
        assert_eq!(registry.removal_tombstones_evicted(), 0);
    }

    #[test]
    fn a_fenced_update_reports_the_record_it_displaced() {
        let registry = ReplicatorRegistry::new();
        let peer = random_peer_id();
        let users = ReplicatorInfo::from_raw(peer.clone(), vec!["users".into()], vec![]);
        let posts = ReplicatorInfo::from_raw(peer.clone(), vec!["posts".into()], vec![]);

        let applied = registry.set_replicator_info_at(users.clone(), 1);
        assert_eq!(applied, FencedUpdate::Applied(None));
        let displaced = registry.set_replicator_info_at(posts.clone(), 2);
        assert_eq!(
            displaced.displaced().map(|info| info.collections.clone()),
            Some(vec!["users".to_string()])
        );
        let removed = registry.remove_peer_at(&peer, 3);
        assert_eq!(
            removed.displaced().map(|info| info.collections.clone()),
            Some(vec!["posts".to_string()])
        );
        assert_eq!(registry.remove_peer_at(&peer, 4).displaced(), None);
    }

    #[test]
    fn test_replicator_registry_roundtrip() {
        let registry1 = ReplicatorRegistry::new();
        let peer1 = random_peer_id();
        let peer2 = random_peer_id();

        registry1.add_replicator("users", &peer1);
        registry1.add_replicator("posts", &peer1);
        registry1.add_replicator("users", &peer2);
        registry1.add_replicator("comments", &peer2);

        let infos = registry1.list_replicator_info();

        let registry2 = ReplicatorRegistry::new();
        let (loaded, skipped) = registry2.load_from_infos(&infos);
        assert_eq!(loaded, 2);
        assert_eq!(skipped, 0);

        assert_eq!(
            registry1.is_replicator("users", &peer1),
            registry2.is_replicator("users", &peer1)
        );
        assert_eq!(
            registry1.is_replicator("posts", &peer1),
            registry2.is_replicator("posts", &peer1)
        );
        assert_eq!(
            registry1.is_replicator("users", &peer2),
            registry2.is_replicator("users", &peer2)
        );
        assert_eq!(
            registry1.is_replicator("comments", &peer2),
            registry2.is_replicator("comments", &peer2)
        );
    }
}
