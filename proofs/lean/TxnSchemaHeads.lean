-- A collection patch hashes the latest head and the next priority. A
-- transaction stores that pair under the collection ID and saves its map
-- before each statement. A rolled-back patch must leave the map as it was.
-- Rust: txn/mod.rs DbTxn::stage_schema_head, DbTxn::rollback_statement_savepoint
-- and definition/patch/store.rs store_new_version.
-- These proofs check the abstract maps. The TLA model checks publication order
-- and the Rust scenarios exercise the storage savepoint and commit callbacks.

namespace TxnSchemaHeads

-- The head's identity and priority together determine the next patch's inputs.
abbrev Head := Nat × Nat
-- A collection ID looks up the head and priority staged for that collection.
abbrev Heads := Nat → Option Head

-- Replacing one collection's entry keeps every other collection's entry.
def stage (heads : Heads) (collection : Nat) (head : Head) : Heads :=
  fun key => if key = collection then some head else heads key

-- The local lookup takes precedence over the committed head.
def inputs (localHeads : Heads) (collection : Nat) (nodeHead : Head) : Head :=
  let head := (localHeads collection).getD nodeHead
  (head.1, head.2 + 1)

-- Rollback discards the working map and restores the saved map.
def rollback (saved _working : Heads) : Heads := saved

-- Staging a head gives the next branch the same inputs as publishing that head.
theorem staged_matches_committed (heads : Heads) (collection : Nat)
    (head nodeHead : Head) :
    inputs (stage heads collection head) collection nodeHead =
      inputs (fun _ => none) collection head := by
  -- Both lookups yield the same pair before the priority advances.
  simp [inputs, stage]

-- Staging one collection's head leaves another collection's inputs alone.
theorem other_collection_unchanged (heads : Heads) (collection other : Nat)
    (head nodeHead : Head) (different : other ≠ collection) :
    inputs (stage heads collection head) other nodeHead =
      inputs heads other nodeHead := by
  -- Searching for a different key uses the original map.
  simp [inputs, stage, different]

-- The next branch gets the same inputs with or without a rolled-back patch.
theorem rollback_restores_inputs (saved : Heads) (changed reader : Nat)
    (head nodeHead : Head) :
    inputs (rollback saved (stage saved changed head)) reader nodeHead =
      inputs saved reader nodeHead := by
  -- Restoring the saved map restores every lookup.
  rfl

-- A collection's ID is forbidden when its last version is deleted.
-- The next creation removes that mark from the same collection ID.
def setForbidden (marks : Nat → Bool) (collection : Nat) (value : Bool) : Nat → Bool :=
  fun key => if key = collection then value else marks key

-- A deletion followed by recreation leaves the ID visible, preserving other marks.
theorem recreation_clears_forbid (marks : Nat → Bool) (collection : Nat) :
    setForbidden (setForbidden marks collection true) collection false =
      setForbidden marks collection false := by
  -- For every key, creation replaces the deletion's mark or leaves the key alone.
  funext key
  by_cases sameKey : key = collection <;> simp [setForbidden, sameKey]

-- Deletion gives the chosen surviving version a height equal to the survivor count.
def survivingHead (chosen survivors : Nat) : Head := (chosen, survivors)

-- A patch after deletion uses the survivor and its count in either grouping.
theorem deletion_inputs (heads : Heads) (collection chosen survivors : Nat)
    (oldHead : Head) :
    inputs (stage heads collection (survivingHead chosen survivors)) collection oldHead =
      (chosen, survivors + 1) := by
  -- The staged survivor replaces the entry for the deleted head.
  simp [inputs, stage, survivingHead]

-- A rename stages the definition under the registered key.
def renameEntry (cache : Nat → Option Nat) (registered definition : Nat) :
    Nat → Option Nat :=
  fun key => if key = registered then some definition else cache key

-- The registered key yields the renamed definition and any other key keeps its answer.
theorem rename_lookup (cache : Nat → Option Nat) (registered definition other : Nat)
    (different : other ≠ registered) :
    renameEntry cache registered definition registered = some definition ∧
      renameEntry cache registered definition other = cache other := by
  -- Only the registered key is replaced.
  simp [renameEntry, different]

end TxnSchemaHeads
