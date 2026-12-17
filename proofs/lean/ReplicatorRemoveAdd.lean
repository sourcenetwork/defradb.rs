/-!
The story: a replicator has a durable record and a live copy. Each committed
change carries a generation. A removal narrows or deletes the durable record
and returns what it left with its generation; an add can commit before or
after it, and either change's live copy can be applied after the other's.

What must never happen: an older live snapshot overwrites a newer one, an add
older than a removal that deleted the peer brings the peer back, or a removal
drops a collection the caller did not ask it to remove.

Rust owners: crates/database/p2p/src/access/registry.rs
`ReplicatorRegistry::set_replicator_info_at`, `remove_peer_at` (the bounded
`removed_at` watermark) and `names_collection_at`; 
crates/surfaces/p2p-adapter/src/replicator_persist.rs `narrowed` and
`removal_rewrite`; crates/database/p2p/src/explicit_replay.rs `retain_at` and
`replace_at`; crates/database/p2p/src/sync/coordinator/replicators.rs
`create_replicator_info_at` and `unsubscribe_orphaned_collections`.

The subscription rules (`create_replicator_info_at`'s fence and
`unsubscribe_orphaned_collections`'s re-check) are modelled in
`proofs/tla/ReplicatorSubscriptionFence.tla`; the theorems below are the
registry-side facts they read.
-/

namespace ReplicatorRemoveAdd

-- The live registry's view of one peer: the newest generation applied to it,
-- kept even after a removal deleted the peer, and its collections, or
-- `none` once a removal deleted it.
structure Live where
  -- The newest generation applied for this peer, live or removed.
  watermark : Nat
  -- The peer's collections, or `none` when no live entry remains.
  record : Option (List Nat)

-- Apply the snapshot a change committed at `generation` (`none` for a removal
-- that deleted the peer), unless a newer generation was already applied.
def applySnapshot (current : Live) (generation : Nat) (snapshot : Option (List Nat)) : Live :=
  if generation < current.watermark then current
  else { watermark := generation, record := snapshot }

-- Narrow a record by removing exactly the requested collection IDs.
def narrow (collections removed : List Nat) : List Nat :=
  collections.filter (fun collection => decide (collection ∉ removed))

-- A snapshot at least as new as the watermark replaces the live view.
theorem newer_snapshot_wins (current : Live) (generation : Nat) (snapshot : Option (List Nat))
    (h : current.watermark ≤ generation) :
    applySnapshot current generation snapshot = { watermark := generation, record := snapshot } := by
  simp [applySnapshot, Nat.not_lt.mpr h]

-- An older snapshot leaves the live view as it is.
theorem stale_snapshot_is_ignored (current : Live) (generation : Nat) (snapshot : Option (List Nat))
    (h : generation < current.watermark) :
    applySnapshot current generation snapshot = current := by
  simp [applySnapshot, h]

-- A removal that deleted the peer at `removedAt` keeps that generation, so an
-- add that committed earlier and applies afterwards does not restore the peer.
theorem older_add_after_full_removal_stays_removed (current : Live) (removedAt addedAt : Nat)
    (collections : List Nat) (hRemoval : current.watermark ≤ removedAt)
    (hOlder : addedAt < removedAt) :
    (applySnapshot (applySnapshot current removedAt none) addedAt (some collections)).record = none := by
  simp [applySnapshot, Nat.not_lt.mpr hRemoval, hOlder]

-- A removal already on disk is followed by an add with a newer generation;
-- when the removal's old live snapshot arrives last, the add remains.
theorem add_after_remove_survives_stale_apply (current : Live) (removedAt addedAt : Nat)
    (removed added : Option (List Nat)) (hAdd : current.watermark ≤ addedAt)
    (hOlder : removedAt < addedAt) :
    applySnapshot (applySnapshot current addedAt added) removedAt removed
      = { watermark := addedAt, record := added } := by
  simp [applySnapshot, Nat.not_lt.mpr hAdd, hOlder]

-- Removing a collection drops that collection from the durable record.
theorem removed_collection_is_gone (collections removed : List Nat) (collection : Nat)
    (h : collection ∈ removed) : collection ∉ narrow collections removed := by
  simp [narrow, h]

-- A collection the removal did not name remains exactly as it was.
theorem unrequested_collection_survives (collections removed : List Nat) (collection : Nat)
    (h : collection ∉ removed) : collection ∈ narrow collections removed ↔ collection ∈ collections := by
  simp [narrow, h]

-- Applying a removal snapshot or filtering a late add keeps only capabilities
-- for collections still in that snapshot.
def retainCaps (cached remaining : List Nat) : List Nat :=
  cached.filter (fun collection => decide (collection ∈ remaining))

-- A retained collection keeps its capability exactly if the add supplied it.
theorem retained_capability_survives (cached remaining : List Nat) (collection : Nat)
    (h : collection ∈ remaining) :
    collection ∈ retainCaps cached remaining ↔ collection ∈ cached := by
  simp [retainCaps, h]

-- A collection absent from the complete snapshot has no surviving capability.
theorem absent_capability_is_cleared (cached remaining : List Nat) (collection : Nat)
    (h : collection ∉ remaining) :
    collection ∉ retainCaps cached remaining := by
  simp [retainCaps, h]

-- A topic is kept only while a live record names its collection: the fence an
-- add checks after subscribing and an orphan cleanup checks after
-- unsubscribing both answer exactly this.
def keepTopic (liveNames remaining : Bool) : Bool :=
  remaining && liveNames

-- A collection no live record names leaves no topic behind, whichever change
-- removed it last.
theorem a_nameless_collection_has_no_topic (liveNames : Bool) :
    keepTopic liveNames false = false := by
  simp [keepTopic]

-- A collection some live record still names keeps its topic.
theorem a_named_collection_keeps_its_topic : keepTopic true true = true := by
  simp [keepTopic]

end ReplicatorRemoveAdd
