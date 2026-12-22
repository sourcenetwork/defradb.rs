/-!
The story: a collection has versions, and its name selects the one active
version. A client patches a version (the parent), which derives a new
version. The patch may write the new version's IsActive (by `add`,
`replace`, `copy`, `move` or `remove`), or leave it out. Left out, the new
version takes its parent's activity: a new version of the active version
becomes the active one and switches its parent off; a new version of an
inactive version stays inactive. Validation checks the activity that will
be stored, so what it approved is what the store writes.

What must never happen: a patch that leaves IsActive out ends with no
active version or with two; validation approving one activity while the
store writes another; an operation that writes IsActive not being counted
as a write.

Rust owners:
  crates/database/db/src/definition/patch/mod.rs  `DB::patch_collection_with_txn` (the
                                                 default, before validation),
                                                 `explicitly_activated`
  crates/foundation/schema/src/definition_validation/update_validators.rs
                                                 `validate_single_version_active`
  crates/database/db/src/definition/patch/store.rs `DB::store_new_version`
TLA+ companion: proofs/tla/CollectionActiveVersion.tla.
-/

namespace CollectionActiveVersion

-- The JSON patch operations a client can send.
inductive Op where
  -- `add` a value at a path
  | add
  -- `replace` the value at a path
  | replace
  -- `copy` a value from another path
  | copy
  -- `move` a value from another path
  | move
  -- `remove` the value at a path
  | remove
  -- `test` a value, writing nothing
  | test
  deriving DecidableEq, Repr

-- `explicitly_activated`: every operation but `test` writes the path it names.
def writes : Op → Bool
  -- a test only compares
  | .test => false
  -- every other operation changes its path
  | _ => true

-- A version's activity is a function from version number to active or not.
abbrev Activity := Nat → Bool

-- The activity the store writes for the new version: the written value when
-- the patch wrote IsActive, else the parent's.
def applied (act : Activity) (parent : Nat) (written : Option Bool) : Bool :=
  -- a written IsActive wins; a left-out one inherits the parent's
  written.getD (act parent)

-- The activity validation checks: the same value, since the default is
-- applied before validation.
def seen (act : Activity) (parent : Nat) (written : Option Bool) : Bool :=
  -- validation reads the version after the default is applied
  applied act parent written

-- The activity after deriving `fresh` from `parent` with activity `d`: an
-- active new version switches its parent off.
def after (act : Activity) (parent fresh : Nat) (d : Bool) : Activity :=
  fun v =>
    -- the new version gets `d`
    if v = fresh then d
    -- an active new version replaces its parent
    else if d && v == parent then false
    -- every other version keeps its activity
    else act v

-- Exactly one version, `s`, is active.
def onlyActive (act : Activity) (s : Nat) : Prop :=
  -- each version is active exactly when it is `s`
  ∀ v, act v = decide (v = s)

-- Every operation that can write IsActive counts as a write, copy and move
-- included; only `test` does not.
theorem copy_and_move_count : writes .copy = true ∧ writes .move = true ∧
    writes .remove = true := by
  -- each case is a definition unfolding
  exact ⟨rfl, rfl, rfl⟩

-- What validation approves is what the store writes.
theorem seen_is_stored (act : Activity) (parent : Nat) (written : Option Bool) :
    seen act parent written = applied act parent written := by
  -- `seen` is `applied` by definition
  rfl

-- Leaving IsActive out on an inactive parent keeps the new version inactive.
theorem omitted_inactive_parent (act : Activity) (parent : Nat)
    (h : act parent = false) : applied act parent none = false := by
  -- the default is the parent's activity
  simpa [applied] using h

-- Leaving IsActive out keeps exactly one active version: the selected one when
-- the parent is inactive, the new version when the parent was the active one.
theorem omitted_keeps_one_active (act : Activity) (sel parent fresh : Nat)
    (hone : onlyActive act sel) (hfresh : fresh ≠ sel) :
    ∃ s, onlyActive (after act parent fresh (applied act parent none)) s := by
  -- split on whether the parent is the selected version
  by_cases hp : parent = sel
  · -- the parent was active: the new version takes over
    refine ⟨fresh, fun v => ?_⟩
    -- unfold the definitions and the parent's activity
    have hap : act parent = true := by rw [hone parent]; simp [hp]
    -- each version: the new one, the parent, or another
    by_cases hv : v = fresh
    · simp [after, applied, hap, hv]
    · by_cases hvp : v = parent
      · simp [after, applied, hap, hv, hvp]
      · have hvs : v ≠ sel := fun e => hvp (e.trans hp.symm)
        simp [after, applied, hap, hv, hvp, hone v, hvs]
  · -- the parent was inactive: nothing changes but a new inactive version
    refine ⟨sel, fun v => ?_⟩
    -- the parent's activity is false
    have hap : act parent = false := by rw [hone parent]; simp [hp]
    -- each version: the new one or another
    by_cases hv : v = fresh
    · simp [after, applied, hap, hv, hfresh]
    · simp [after, applied, hap, hv, hone v]

end CollectionActiveVersion
