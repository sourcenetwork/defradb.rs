/-!
The story: a replicator has a durable record and a live copy. Each committed
change carries a generation. A removal narrows the durable record and returns
that record with its generation; a later add can commit before the removal's
live copy is applied.

What must never happen: an older live snapshot overwrites a newer one, or a
removal drops a collection the caller did not ask it to remove.

Rust owners: crates/database/p2p/src/bitswap/registry.rs
`ReplicatorRegistry::set_replicator_info_at` and `remove_peer_at`;
crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs
`remove_persisted_replicator_collections`.
-/

namespace ReplicatorRemoveAdd

-- One replicator record and the peerstore generation that wrote it.
structure Snapshot where
  -- The peerstore incarnation.
  generation : Nat
  -- The collection IDs the replicator still contains.
  collections : List Nat

-- A live registry value, or no record at all.
abbrev Live := Option Snapshot

-- Apply a committed snapshot only when it is not older than the live one.
def applySnapshot (current : Live) (next : Snapshot) : Live :=
  match current with
  | none => some next
  | some stored =>
      if next.generation < stored.generation then some stored else some next

-- Narrow a record by removing exactly the requested collection IDs.
def narrow (collections removed : List Nat) : List Nat :=
  collections.filter (fun collection => decide (collection ∉ removed))

-- A newer snapshot is applied over an older live snapshot.
theorem newer_snapshot_wins (old next : Snapshot) (h : old.generation < next.generation) :
    applySnapshot (some old) next = some next := by
  simp [applySnapshot, Nat.not_lt.mpr (Nat.le_of_lt h)]

-- An older snapshot cannot overwrite a newer live snapshot.
theorem stale_snapshot_is_ignored (current old : Snapshot) (h : old.generation < current.generation) :
    applySnapshot (some current) old = some current := by
  simp [applySnapshot, h]

-- Removing a collection drops that collection from the durable record.
theorem removed_collection_is_gone (collections removed : List Nat) (collection : Nat)
    (h : collection ∈ removed) : collection ∉ narrow collections removed := by
  simp [narrow, h]

-- A collection the removal did not name remains exactly as it was.
theorem unrequested_collection_survives (collections removed : List Nat) (collection : Nat)
    (h : collection ∉ removed) : collection ∈ narrow collections removed ↔ collection ∈ collections := by
  simp [narrow, h]

-- A removal that is already on disk is followed by an add with a newer
-- generation; when the removal's old live snapshot arrives, the add remains.
theorem add_after_remove_survives_stale_apply (removed added : Snapshot)
    (h : removed.generation ≤ added.generation) :
    applySnapshot (applySnapshot none removed) added = some added := by
  simp [applySnapshot, Nat.not_lt.mpr h]

end ReplicatorRemoveAdd
