//! PQ codes of a resident-codes index, kept in memory and shared by every
//! search on the node, beside the copy of its pending list that every DiskANN
//! index keeps ([`PendingCache`]).
//!
//! Codes only order the walk; the final ranking reads full vectors inside the
//! query's transaction. So a stale or missing code can cost recall but never
//! correctness, and the cache needs no transactional bookkeeping: it reloads
//! when a merge or a training has run since it was loaded, and fills misses as
//! it goes. A reader names the [`Version`] it reads, so nothing has to evict
//! the codes of a build that was cleared and built again.
//!
//! What it holds is charged to the node's [`MemoryBudget`]. A load takes
//! codes until the budget has no more room, and a miss is kept only where
//! there is room for it; a code left out is read from storage each time. A
//! reload drops the old codes first, so they never squeeze the new ones out
//! (`proofs/tla/VectorMemoryBudget.tla`), and only one search reloads each
//! version: the others read codes from storage until it is done. A running
//! merge charges the codes it keeps of its own writes the same way, taking
//! none while a reload runs (`MergeCodes` in `record.rs`). Once the sweep's
//! merge commits, the codes it made old are given back
//! ([`release_superseded`](CodeCache::release_superseded)).
//!
//! Room is first-come, with one exception: a search that keeps being refused
//! room can take the codes of an index that has gone idle
//! ([`reclamation`](super::reclamation)). The idle index's bytes go back to
//! the budget once the searches still reading them let go, and it takes room
//! again like any other when it is searched or reloaded.

use std::sync::atomic::{fence, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use kovan::{Atom, AtomGuard};
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use rapidhash::RapidHashMap;

use super::codec::{Version, NO_CLUSTER};
use super::pending_cache::{PendingCache, PendingUpdate};
use super::reclamation::{Activity, Registry, Search};
use super::reload::Reload;
use crate::index::error::{Error, Result};
use crate::index::vector::budget::{Charge, MemoryBudget};
use crate::index::vector::quantize::ProductQuantizer;
use crate::index::vector::store::NodeId;

/// Codes loaded in one pass, back to back in one array with an index of where
/// each starts. A concurrent map holding each code as its own allocation cost
/// about six times the codes themselves at 1M vectors.
///
/// Each slot is the code alone, so neighbours can read the hot bytes at the
/// same density as an unclustered index. A parallel array holds each node's
/// cluster, which names its record's key, or [`NO_CLUSTER`] for a node whose
/// record is keyed by its id alone.
#[derive(Debug, Default)]
pub struct Codes {
    index: RapidHashMap<NodeId, u64>,
    bytes: Vec<u8>,
    len: usize,
}

/// A node's code and the cluster its record is keyed by, if any.
pub type Coded = (Vec<u8>, Option<u32>);

impl Codes {
    /// Every code of one index has the same length, set by the first; a code
    /// of another length would shift every later slot, so it is refused.
    pub fn insert(&mut self, id: NodeId, code: &[u8], cluster: Option<u32>) -> Result<()> {
        if self.index.is_empty() {
            self.len = code.len();
        }
        if code.len() != self.len {
            return Err(Error::DiskAnnCodeLength {
                id: id.0,
                expected: self.len,
                got: code.len(),
            });
        }
        let slot = u32::try_from(self.bytes.len() / self.len)
            .map_err(|_| Error::DiskAnnCodeSlots { id: id.0 })?;
        let cluster = cluster.unwrap_or(NO_CLUSTER);
        self.index
            .insert(id, u64::from(slot) | (u64::from(cluster) << 32));
        self.bytes.extend_from_slice(code);
        Ok(())
    }

    fn get(&self, id: NodeId) -> Option<(&[u8], Option<u32>)> {
        let tagged = *self.index.get(&id)?;
        let slot = tagged as u32 as usize;
        let code = &self.bytes[slot * self.len..][..self.len];
        let cluster = (tagged >> 32) as u32;
        Some((code, (cluster != NO_CLUSTER).then_some(cluster)))
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.index.shrink_to_fit();
        self.bytes.shrink_to_fit();
    }

    /// The bytes the codes and their index occupy as allocated.
    pub fn resident_bytes(&self) -> u64 {
        let slots = table_slots(self.index.capacity());
        (self.bytes.capacity() + slots * CODE_SLOT_BYTES) as u64
    }

    /// At least what [`resident_bytes`](Self::resident_bytes) is once a
    /// `code_len`-byte code is added and the codes are shrunk to fit: the
    /// index keeps its slots at most seven eighths full and rounds them up
    /// to a power of two, at least eight, so a code can count more than two
    /// slots.
    pub fn bound_with_one_more(&self, code_len: usize) -> u64 {
        let codes = self.index.len() + 1;
        let slots = (codes * 8).div_ceil(7).next_power_of_two().max(8);
        (codes * code_len + slots * CODE_SLOT_BYTES) as u64
    }
}

/// A slot of the code index: its key, its slot number and a control byte.
const CODE_SLOT_BYTES: usize = size_of::<(NodeId, u64)>() + 1;

/// What a miss, or a code a merge keeps, costs besides its code: the key, the
/// code's vector and cluster, and a slot in the map.
pub(super) const MISS_OVERHEAD: u64 = (size_of::<NodeId>() + size_of::<Coded>() + 16) as u64;

/// The slots behind a hash table with room for `capacity` entries, which it
/// keeps at most seven eighths full.
fn table_slots(capacity: usize) -> usize {
    match capacity {
        0 => 0,
        1..7 => capacity + 1,
        _ => (capacity * 8).div_ceil(7),
    }
}

/// A reload swaps the whole `Loaded` in one step, and misses fill a small
/// map beside the loaded codes. A fill that races a reload can land in the
/// map the reload just replaced; that code is read again on its next miss.
#[derive(Debug)]
pub struct CodeCache {
    pub(super) loaded: Atom<Arc<Loaded>>,
    pub pending: PendingCache,
    quantizers: Atom<SharedQuantizers>,
    budget: Arc<MemoryBudget>,
    /// The next reload's ticket.
    reloads: AtomicU64,
    /// The caches this one may take room from; none outside a node.
    registry: Weak<Registry>,
    pub(super) activity: Activity,
}

/// A cache nothing is refused from, for an index used outside a node.
impl Default for CodeCache {
    fn default() -> Self {
        Self::with_budget(MemoryBudget::unlimited())
    }
}

/// The quantizers of the last `SHARED_TRAININGS` trainings shared, newest
/// first.
type SharedQuantizers = [Option<SharedQuantizer>; SHARED_TRAININGS];

/// Two, so writers on each side of a rebuild (old snapshots and new) both
/// find theirs instead of evicting each other's on every transaction.
// ponytail: a third training live at once still rebuilds per transaction;
// widen if a rebuild can start before the previous one's writers drain.
const SHARED_TRAININGS: usize = 2;

/// A quantizer and the training whose codebooks it was built from.
#[derive(Debug, Clone)]
struct SharedQuantizer {
    training: u128,
    quantizer: Arc<ProductQuantizer>,
}

/// A reload's claim on a cache: the version it loads, and a ticket no
/// other reload has, so a reload that was taken over never mistakes a later
/// reload of its version for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Claim {
    pub(super) version: Version,
    pub(super) ticket: u64,
}

#[derive(Debug)]
pub(super) struct Loaded {
    /// The index was dropped: nothing is kept or loaded here again.
    pub(super) detached: bool,
    /// The version the codes were loaded at; `None` until loaded.
    pub(super) version: Option<Version>,
    /// The reload running, if any: the version it loads and its ticket.
    /// The codes were dropped for it, and misses are not kept, so the reload
    /// has the room they held.
    pub(super) loading: Option<Claim>,
    codes: Codes,
    misses: HopscotchMap<NodeId, Coded, RandomState>,
    /// What `codes` holds.
    codes_charge: Charge,
    /// What `misses` holds.
    misses_charge: Charge,
}

impl Loaded {
    pub(super) fn empty(
        budget: &Arc<MemoryBudget>,
        version: Option<Version>,
        loading: Option<Claim>,
    ) -> Self {
        Self {
            detached: false,
            version,
            loading,
            codes: Codes::default(),
            misses: HopscotchMap::default(),
            codes_charge: Charge::empty(budget),
            misses_charge: Charge::empty(budget),
        }
    }

    /// Gives back what this copy holds now that it is no longer current,
    /// rather than when the last search reading it lets go.
    pub(super) fn release(&self) {
        self.codes_charge.release();
        self.misses_charge.release();
    }
}

impl CodeCache {
    /// A cache whose codes and pending copy are charged to `budget`.
    pub fn with_budget(budget: Arc<MemoryBudget>) -> Self {
        Self {
            loaded: Atom::new(Arc::new(Loaded::empty(&budget, None, None))),
            pending: PendingCache::with_budget(budget.clone()),
            quantizers: Atom::default(),
            budget,
            reloads: AtomicU64::new(0),
            registry: Weak::new(),
            activity: Activity::default(),
        }
    }

    /// A cache that can take room from the idle caches of `registry`.
    pub(super) fn with_registry(budget: Arc<MemoryBudget>, registry: &Arc<Registry>) -> Self {
        let mut cache = Self::with_budget(budget);
        cache.registry = Arc::downgrade(registry);
        cache
    }

    /// Counts a search of this index, for the caches of a node with a budget
    /// to reclaim within.
    pub(super) fn search(&self) -> Option<Search<'_>> {
        if self.budget.limit() == 0 {
            return None;
        }
        let registry = self.registry.upgrade()?;
        (!self.detached()).then(|| Search::begin(self, registry))
    }

    pub(super) fn detached(&self) -> bool {
        self.loaded.load().detached
    }

    /// The codes held, if they can be reclaimed: they hold bytes, and the
    /// index was last searched at or before `idle_through`. A copy a reload
    /// has claimed and the copy of a dropped index hold nothing, so neither
    /// is ever taken.
    pub(super) fn idle(&self, idle_through: u64) -> Option<AtomGuard<'_, Arc<Loaded>>> {
        let current = self.loaded.load();
        let held = current.codes_charge.bytes() + current.misses_charge.bytes();
        (held > 0 && self.activity.last_search() <= idle_through).then_some(current)
    }

    /// Swaps out the codes [`idle`](Self::idle) saw, unless they were
    /// replaced since. A search that began between the idle check and the
    /// swap changed nothing the swap compares, so the check runs again after
    /// it and the codes go back if the index is no longer idle
    /// (`proofs/tla/VectorCacheReclamation.tla` `Restore`).
    ///
    /// The version is kept, so the index fills its working set on demand
    /// when searched again instead of loading every code at once. The codes
    /// keep their charge until the last search reading them lets go: the
    /// room is not handed out twice.
    pub(super) fn take(&self, current: AtomGuard<'_, Arc<Loaded>>, idle_through: u64) -> bool {
        let retired = Arc::clone(&current);
        let empty = Arc::new(Loaded::empty(&self.budget, retired.version, None));
        let Ok(published) = self.loaded.compare_and_swap(&current, empty) else {
            return false;
        };
        // Paired with the fence in `Activity::publish`.
        fence(Ordering::SeqCst);
        if self.activity.last_search() <= idle_through {
            return true;
        }
        // If the empty copy was itself replaced, a reload or a drop owns the
        // cache now and the retired codes stay retired.
        self.loaded.compare_and_swap(&published, retired).is_err()
    }

    /// Gives back the codes and misses held of a version that `merged`, the
    /// graph a committed merge wrote, made old: no reader of that graph or a
    /// later one can use them. The old version stays named, holding nothing,
    /// so a reader of it still finds nothing to load and a reader of `merged`
    /// still loads.
    ///
    /// Left alone: a reload under way, with its claim and its room; codes of
    /// `merged`, of a later version or of another training in the same epoch
    /// (codes of an earlier epoch go, whatever their training); and a cache
    /// that names no version, as a dropped index's does
    /// (`proofs/tla/VectorMemoryBudget.tla` `Release`).
    ///
    /// The table is replaced even when it holds nothing, so a
    /// [`take`](Self::take) under way cannot put the old codes back
    /// (`proofs/tla/VectorCacheReclamation.tla` `MergeRelease`).
    pub fn release_superseded(&self, merged: Version) {
        let mut replaced = None;
        self.loaded.rcu(|current| {
            replaced = None;
            let superseded = current
                .version
                .is_some_and(|held| held != merged && merged.covers(held));
            if !superseded || current.loading.is_some() {
                return current.clone();
            }
            replaced = Some(current.clone());
            Arc::new(Loaded::empty(&self.budget, current.version, None))
        });
        if let Some(replaced) = replaced {
            replaced.release();
            // As in a reload: the replaced table goes now rather than when
            // this thread retires more.
            kovan::flush();
        }
    }

    /// Empties the cache of a dropped index for good.
    pub(super) fn detach(&self) {
        let mut empty = Loaded::empty(&self.budget, None, None);
        empty.detached = true;
        self.loaded.store(Arc::new(empty));
        self.pending.close();
    }

    pub fn budget(&self) -> &Arc<MemoryBudget> {
        &self.budget
    }

    /// A ticket no reload of this cache has had.
    pub(super) fn next_ticket(&self) -> u64 {
        self.reloads.fetch_add(1, Ordering::Relaxed)
    }

    /// The quantizer built from `training`'s codebooks, if one was shared.
    ///
    /// Codebooks are written once, by the training that names them, so a
    /// match is the stored codebooks whatever snapshot the caller reads.
    pub fn quantizer(&self, training: u128) -> Option<Arc<ProductQuantizer>> {
        self.quantizers
            .load()
            .iter()
            .flatten()
            .find(|shared| shared.training == training)
            .map(|shared| shared.quantizer.clone())
    }

    /// Shares `quantizer`, built from `training`'s codebooks, as the newest.
    /// A training already shared keeps the quantizer it has; otherwise the
    /// oldest of the `SHARED_TRAININGS` is dropped to make room.
    pub fn share_quantizer(&self, training: u128, quantizer: Arc<ProductQuantizer>) {
        let fresh = SharedQuantizer {
            training,
            quantizer,
        };
        self.quantizers.rcu(|current| {
            if current
                .iter()
                .flatten()
                .any(|shared| shared.training == training)
            {
                return current.clone();
            }
            std::array::from_fn(|slot| match slot {
                0 => Some(fresh.clone()),
                older => current[older - 1].clone(),
            })
        });
    }

    /// A node's code and cluster. The cluster may be another version's:
    /// a search that finds no record under it reads the node's own.
    pub fn get(&self, id: NodeId) -> Option<Coded> {
        self.get_at(id, None)
    }

    /// [`get`](Self::get) for a search reading at `version`: only codes
    /// loaded at that version, so it never ranks by another's.
    pub fn get_at(&self, id: NodeId, version: Option<Version>) -> Option<Coded> {
        let loaded = self.loaded.load();
        if version.is_some() && version != loaded.version {
            return None;
        }
        match loaded.codes.get(id) {
            Some((code, cluster)) => Some((code.to_vec(), cluster)),
            None => loaded.misses.get(&id),
        }
    }

    /// Whether [`get`](Self::get) would find a code, without copying it.
    pub fn contains(&self, id: NodeId) -> bool {
        self.contains_at(id, None)
    }

    /// [`get_at`](Self::get_at) without the copy: whether a code is held for
    /// a read at `version`.
    pub(super) fn contains_at(&self, id: NodeId, version: Option<Version>) -> bool {
        let loaded = self.loaded.load();
        (version.is_none() || version == loaded.version)
            && (loaded.codes.index.contains_key(&id) || loaded.misses.contains_key(&id))
    }

    /// Keeps a code read on a miss, where the budget has room for it and no
    /// reload is waiting for that room. A read at `version` keeps it only
    /// beside codes of that version. False only when the budget refused the
    /// code: a reload in progress, another version and a dropped index are
    /// not pressure on the budget.
    pub fn insert_at(&self, id: NodeId, coded: Coded, version: Option<Version>) -> bool {
        let loaded = self.loaded.load();
        if loaded.detached
            || loaded.loading.is_some()
            || (version.is_some() && version != loaded.version)
            || loaded.misses.contains_key(&id)
        {
            return true;
        }
        let bytes = coded.0.len() as u64 + MISS_OVERHEAD;
        if !loaded.misses_charge.grow(bytes) {
            return false;
        }
        if loaded.misses.insert_if_absent(id, coded).is_some() {
            loaded.misses_charge.shrink(bytes);
        }
        true
    }

    /// Starts reloading the codes for `version`, unless they already cover it
    /// or another search's reload is under way. The old codes are dropped
    /// first, so their room goes to the new ones.
    pub fn begin_reload(&self, version: Version) -> Option<Reload<'_>> {
        Reload::begin(self, version)
    }

    /// Publishes a pending-list copy unless a code reload is running, so the
    /// pending copy cannot take the room that reload reserved.
    pub fn publish_pending(&self, next: Arc<super::pending_cache::Copy>) {
        self.pending.publish_if(next, || self.takes_room());
    }

    /// Whether anything may take room beside the codes: not while a reload
    /// runs, which dropped them to have it, and never for a dropped index.
    pub(super) fn takes_room(&self) -> bool {
        let loaded = self.loaded.load();
        !loaded.detached && loaded.loading.is_none()
    }

    /// Holds off a reload's start while the caller takes room beside the
    /// codes, so the reload never finds the room it freed already gone.
    /// `None` where [`takes_room`](Self::takes_room) is false, and while the
    /// pending copy is being published or cleared.
    pub(super) fn hold_room(&self) -> Option<PendingUpdate<'_>> {
        let update = self.pending.begin_update()?;
        self.takes_room().then_some(update)
    }

    /// Whether the codes [`cover`](Version::covers) `version`.
    pub fn is_current(&self, version: Version) -> bool {
        self.loaded
            .load()
            .version
            .is_some_and(|held| held.covers(version))
    }

    /// The bytes the loaded codes and the misses hold.
    pub fn resident_bytes(&self) -> u64 {
        let loaded = self.loaded.load();
        loaded.codes_charge.bytes() + loaded.misses_charge.bytes()
    }

    /// Replaces every code, unless the codes held already cover `version`.
    /// Codes the budget has no room for are not kept.
    pub fn replace(&self, version: Version, codes: Codes) {
        self.replace_charged(version, codes, Charge::empty(&self.budget), None);
    }

    /// [`replace`](Self::replace) with the room `charge` already took for
    /// the codes, settled to what they hold once shrunk to fit. A reload's
    /// replace names its `claim`, and replaces only while the reload still
    /// holds it: in the same step, so a reload that took it over never has
    /// its claim wiped by an older one's codes.
    pub(super) fn replace_charged(
        &self,
        version: Version,
        mut codes: Codes,
        mut charge: Charge,
        claim: Option<Claim>,
    ) {
        codes.shrink_to_fit();
        if !charge.settle(codes.resident_bytes()) {
            charge.release();
            codes = Codes::default();
        }
        let mut fresh = Loaded::empty(&self.budget, Some(version), None);
        fresh.codes = codes;
        fresh.codes_charge = charge;
        let fresh = Arc::new(fresh);
        let mut replaced = None;
        self.loaded.rcu(|current| {
            replaced = None;
            let newer = !current.version.is_some_and(|held| held.covers(version));
            if !current.detached && newer && (claim.is_none() || current.loading == claim) {
                replaced = Some(current.clone());
                fresh.clone()
            } else {
                current.clone()
            }
        });
        match replaced {
            Some(replaced) => replaced.release(),
            None => fresh.release(),
        }
        // The replaced codes are retired to this thread; reclaim them now
        // rather than holding two copies until the thread retires more.
        kovan::flush();
    }
}

#[cfg(test)]
#[path = "../../../../../tests/vector/code_release_table.rs"]
mod tests;
