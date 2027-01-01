/-!
The story. One document waits on another's storage: its pending entry holds a
storage blocker, the block it is told to wait for. When a park arrives for a
document the table has no entry for, the park makes a new entry that is
parked from the start and records the block; when the document is already
recorded, the park keeps the entry it has - its registration stays a
registration - and only gains the blocker. The retry clock looks which
blockers are over and then clears them in a second step; in between, the
document can be told to wait for a newer block, and the clear must leave that
newer wait alone or the document is tried while the newer block is still
being stored. What must never happen: a park replaces the origin of an entry
that already exists, a clear ends a wait it was not told about, or a clear
that ignores which block was released ends a newer wait.

Rust: crates/database/p2p/src/sync/manager/process/pending_dag.rs
`SyncManager::defer_pending_dag_for_storage` (park: an existing entry keeps
its origin and only gains the blocker; a root with no entry becomes one of
origin `Parked`), `SyncManager::due_pending_dag_retries` (the collect step:
which blockers were released) and
`SyncManager::clear_released_storage_blockers` (the clear step: only the
blocker that was seen released is cleared). The orderings between the two
steps are modeled by `proofs/tla/ParkedDagBlocker.tla`. The pending table's
cap is left out here because a refused park writes nothing: there is no entry
to lose an origin on, so the table's fullness cannot change what these proofs
say.

Verify: `cd proofs/lean && lake build ParkedDagEntry`
-/
namespace ParkedDagEntry -- What a park and a clear do to one pending entry.
-- Where an entry came from: a push that registered it, or a park that made it.
inductive Origin where -- The two ways a pending entry can come to be.
  | registration -- A push registered the root durably.
  | parked -- A contended park made the entry, in memory only.
-- One pending entry: where it came from, and the block it waits on if any.
structure Entry where -- The pending table's entry for one document.
  origin : Origin -- Where the entry came from.
  blocker : Option Nat -- The block whose storage the document waits on, or none.
-- Park a document for `block`: keep an entry already there, make one if none.
def park (entry : Option Entry) (block : Nat) : Entry := -- The park the storage contention makes.
  match entry with -- Look at whether the table already holds an entry.
  | some held => { held with blocker := some block } -- Keep the entry, only gain the blocker.
  | none => { origin := Origin.parked, blocker := some block } -- A new parked entry with the blocker.
-- Clear the blocker of the released block, and leave any other blocker alone.
def clear (entry : Entry) (released : Nat) : Entry := -- The comparing clear of one released block.
  if entry.blocker = some released then { entry with blocker := none } else entry -- Compare before clearing.
-- Clear the blocker whatever block was released: the bug, no comparison.
def clearAny (entry : Entry) (_released : Nat) : Entry := { entry with blocker := none } -- The bug: clear any blocker.
-- A park leaves the origin of an entry that was already there unchanged.
theorem park_keeps_origin (held : Entry) (block : Nat) : (park (some held) block).origin = held.origin := rfl -- A park keeps the origin of an entry already there.
-- A park with no entry before it makes an entry that is parked.
theorem park_marks_new_root (block : Nat) : (park none block).origin = Origin.parked := rfl -- A park with no entry makes a parked one.
-- A park records the block it was told to wait for, whether or not there was an entry.
theorem park_records_blocker (entry : Option Entry) (block : Nat) : (park entry block).blocker = some block := by -- A park records the block it waits for.
  cases entry <;> rfl -- Both cases record the block.
-- Clearing the block that was recorded ends that wait.
theorem clear_ends_its_own_wait (entry : Option Entry) (block : Nat) : (clear (park entry block) block).blocker = none := by -- Clearing the recorded block ends that wait.
  simp [clear, park_records_blocker] -- The clear sees its own blocker and empties it.
-- Clearing a released block leaves a newer blocker exactly as the park set it.
theorem clear_keeps_newer_blocker (entry : Option Entry) (released newer : Nat) (h : newer ≠ released) : clear (park entry newer) released = park entry newer := by -- A newer wait survives a clear of an older block.
  simp [clear, park_records_blocker, h] -- The clear sees another blocker and keeps the entry.
-- A clear never changes where an entry came from.
theorem clear_keeps_origin (entry : Entry) (released : Nat) : (clear entry released).origin = entry.origin := by -- A clear never changes an origin.
  unfold clear; split <;> rfl -- Both branches of the clear keep the origin.
-- A clear that ignores which block was released ends a newer wait, so the code must compare.
theorem clearing_any_loses_newer_blocker : ∃ (entry : Entry) (released newer : Nat), newer ≠ released ∧ (clearAny (park (some entry) newer) released).blocker = none := -- A clear that does not compare loses a newer wait.
  ⟨{ origin := Origin.registration, blocker := none }, 0, 1, by decide, rfl⟩ -- A registered entry told to wait for 1, with 0 released in between.
end ParkedDagEntry -- End of the model.
