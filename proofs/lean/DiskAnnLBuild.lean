/-!
# DiskAnnLBuild: an index that exists keeps the `lBuild` it was built with

The story, in plain words. A DiskANN index has a build-list size, `lBuild`.
An index made through the SDL stores it. An index made through the index API
without a DiskANN block stored nothing, and the engine ran it with 100, the
default of the day. The default for a new index is now 64.

So an index can be read in two ways: as it was built (100 when nothing was
stored) or as a new index would be (64). Everywhere an index that already
exists is read back, compared or restored from a backup, it must be read the
first way. A new index is read the second way, and stored with its number
written down, so a later change of the default never touches it.

What must never happen: an index that stores nothing starts running with a
different number after an upgrade, a backup restore changes the number an
index runs with, writing the number down changes what the index runs with, or
`KeepSame` treats a stored 64 as if it were 100.

This file proves that reading an existing index's number down changes nothing
it runs with (`resolve_keeps_running`) and settles after one pass
(`resolve_idempotent`), that a new index's stored number is what it asked for
or 64 (`create_runs_asked_or_current`) and is never changed by a later read
(`create_then_resolve`), that an index with nothing stored runs with 100
(`unstored_runs_legacy`), and what `KeepSame` accepts (`kept_*`).

Rust anchors: `crates/foundation/schema/src/index.rs`
`VectorIndexDescription::diskann_params`, `with_diskann_stored`,
`with_diskann_resolved`, `same_l_build_as_new`, `IndexDescription::with_diskann_resolved`,
`DiskAnnParams::unstored`;
`crates/foundation/schema/src/same_definition.rs` `same_definition`, `same_index`;
`crates/foundation/schema/src/kept.rs` `KeptCollections::keeps_vector_index`;
`crates/database/db/src/index/create.rs` `restore_index_with_context`;
`crates/database/db/src/index/listing.rs` `index_listing`.
-/

namespace DiskAnnLBuild

-- The default `lBuild` of an index that stored nothing: `LEGACY_L_BUILD`.
def legacy : Nat := 100

-- The default `lBuild` of a new index: `DiskAnnParams::default().l_build`.
def current : Nat := 64

-- What an index runs with: the number it stored, or the legacy one when it
-- stored nothing (`diskann_params`).
def running (stored : Option Nat) : Nat := stored.getD legacy

-- Writing an existing index's number down: what it runs with, now stored
-- (`with_diskann_resolved`).
def resolve (stored : Option Nat) : Option Nat := some (running stored)

-- Creating an index: the number it asked for, or the current default, stored
-- (`with_diskann_stored`).
def create (asked : Option Nat) : Option Nat := some (asked.getD current)

-- Writing the number down does not change what the index runs with.
theorem resolve_keeps_running (stored : Option Nat) :
    running (resolve stored) = running stored := by
  -- The stored number is the one the index already ran with.
  simp [resolve, running]

-- Writing the number down twice is writing it down once.
theorem resolve_idempotent (stored : Option Nat) :
    resolve (resolve stored) = resolve stored := by
  -- The second pass finds the number the first one wrote.
  simp [resolve, running]

-- An index that stored nothing runs with the legacy number.
theorem unstored_runs_legacy : running none = 100 := by
  -- The default of the lookup is the legacy number.
  simp [running, legacy]

-- A number an index stored is the one it runs with.
theorem stored_runs_itself (n : Nat) : running (some n) = n := by
  -- The lookup finds the stored number.
  simp [running]

-- A new index runs with what it asked for, or the current default.
theorem create_runs_asked_or_current (asked : Option Nat) :
    running (create asked) = asked.getD current := by
  -- Creating stores that number, and the lookup finds it.
  simp [create, running]

-- A new index that asked for nothing runs with 64.
theorem create_default_runs_64 : running (create none) = 64 := by
  -- Nothing asked means the current default.
  simp [create, running, current]

-- Reading a freshly created index back changes nothing: its number is already
-- written down, so no later default can move it.
theorem create_then_resolve (asked : Option Nat) :
    resolve (create asked) = create asked := by
  -- Both sides are the one stored number.
  simp [resolve, create, running]

-- What `KeepSame` accepts: the SDL's number matches the index's number as it
-- runs, and, because an SDL that omits `lBuild` parses to the current default,
-- a legacy 100 also accepts the current default.
def kept (sdl : Nat) (stored : Option Nat) : Prop :=
  sdl = running stored ∨ (running stored = legacy ∧ sdl = current)

-- An SDL naming the number an index runs with is the same definition.
theorem kept_same_number (stored : Option Nat) : kept (running stored) stored := by
  -- The first alternative holds.
  exact Or.inl rfl

-- An SDL that omits `lBuild` matches an index that stored nothing.
theorem kept_omitted_matches_unstored : kept current none := by
  -- Legacy 100 accepts the current default.
  exact Or.inr ⟨by simp [running, legacy], rfl⟩

-- An SDL that says 100 does not match a stored 64: the SDL cannot have got
-- there by omitting it.
theorem kept_100_refuses_stored_64 : ¬ kept 100 (some 64) := by
  -- Neither alternative holds for these numbers.
  simp [kept, running, legacy, current]

-- An SDL that omits `lBuild` matches a stored legacy 100.
theorem kept_current_matches_stored_legacy : kept current (some legacy) := by
  -- The second alternative holds: the stored number is legacy and the SDL
  -- says the current default.
  exact Or.inr ⟨rfl, rfl⟩

-- KeepSame compares each index by name on its own (`same_definition` pairs
-- indexes up by name and `keeps_vector_index` matches one by that name): the
-- legacy allowance never lets a stored 100 stand in for another index's 64.
-- An entry is its name, the number the SDL asks for, and the number stored.
def keptAll (sdl existing : List (Nat × Nat × Option Nat)) : Prop :=
  ∀ p ∈ sdl, ∃ q ∈ existing, p.1 = q.1 ∧ kept p.2.1 q.2.2

-- A collection stored while the default was 100, holding an index that spells
-- 100 and one whose SDL omits `lBuild` (so parsing to the current default),
-- is kept by that same SDL: each index matches its stored counterpart on its
-- own, the spelled one by equality and the omitting one by the allowance.
theorem mixed_collection_kept :
    keptAll [(1, legacy, some legacy), (2, current, some legacy)]
            [(1, legacy, some legacy), (2, current, some legacy)] := by
  -- The first index matches by its stored number, the second by the allowance.
  intro p hp
  simp only [List.mem_cons, List.not_mem_nil, or_false] at hp
  rcases hp with rfl | rfl
  · refine ⟨(1, legacy, some legacy), by simp, rfl, ?_⟩
    exact Or.inl (by simp [running])
  · refine ⟨(2, current, some legacy), by simp, rfl, ?_⟩
    exact kept_current_matches_stored_legacy

-- The negative direction: an SDL that spells out 100 for an index stored at
-- 64 is not kept, even with a sibling index stored at 100 (the collection the
-- legacy pair was written for). The allowance never crosses from one index to
-- another.
theorem mixed_collection_refuses_other_l_build :
    ¬ keptAll [(1, legacy, some legacy), (2, legacy, some legacy)]
              [(1, legacy, some legacy), (2, legacy, some current)] := by
  -- The second index asks for 100 against a stored 64, which is not kept.
  intro h
  have h2 := h (2, legacy, some legacy) (by simp)
  rcases h2 with ⟨q, hq, hname, hkept⟩
  simp only [List.mem_cons, List.not_mem_nil, or_false] at hq
  rcases hq with rfl | rfl
  · simp at hname
  · exact kept_100_refuses_stored_64 hkept

end DiskAnnLBuild
