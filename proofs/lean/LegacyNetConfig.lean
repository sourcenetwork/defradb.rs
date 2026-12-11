/-!
An operator upgrades a node with an old peer allowlist or bind, and may
replace it with a start flag. The loader can keep the new list, carry the old
list forward, or ask the operator to fix the file; a flag is checked last and
is the value in effect. A nonempty old list must never become an open
endpoint, and a flag's value must be valid on its own.
This models the decision in
crates/entry-points/cli/src/config/removed_keys.rs, migrate_allowlist and
migrate_bind, and config/mod.rs Config::validate, after validating both
lists' shapes and peer IDs. Both allowlist inputs are already canonical peer
identities: Rust validates and canonicalizes each entry before this decision.
Here `normalize` applies the remaining set boundary by removing duplicates and
sorting, so two inputs that differ only in entry order or duplication are one
restriction. A flag names no value, a value the endpoint accepts, or one it
refuses; `start` checks the flag's value first and otherwise the file's.
-/

-- The loader compares canonical peer IDs as sorted sets, independent of input
-- order or duplicates, while keeping whichever list is already stored.
def normalize (peers : List String) : List String :=
  peers.eraseDups.mergeSort (· ≤ ·)

-- The output is either a conflict or the optional current list.
def migrate (old : List String) (current : Option (List String)) :
    Except Unit (Option (List String)) :=
  -- An empty legacy list places no restriction on the current list.
  if old.isEmpty then .ok current
  -- A missing current list takes the legacy list.
  else match current with
  | none => .ok (some old)
  -- Both lists can be present only when they name the same peers.
  | some peers => if normalize peers = normalize old then .ok current else .error ()

/-- A start flag: absent, a value the endpoint accepts, or one it refuses. -/
inductive Flag where
  | none
  | valid (value : String)
  | invalid
  deriving DecidableEq

-- What a node starts with: the value in effect, or a refusal.
def start (file : Except Unit (Option (List String))) (flag : Flag) :
    Except Unit (Option String) :=
  match flag with
  -- The flag's value is the effective one, whatever the file holds.
  | .valid value => .ok (some value)
  | .invalid => .error ()
  -- Only then does the file's own result decide.
  | .none => file.map fun current => current.map toString

-- A successful nonempty migration preserves the legacy restriction after
-- normalizing order and duplicates.
theorem normalized_migration (old : List String) (current result : Option (List String))
    (restricted : old.isEmpty = false) (loaded : migrate old current = .ok result) :
    result.map normalize = some (normalize old) := by
  -- An absent current list keeps the old list. A present list normalizes equal.
  cases current <;> simp [migrate, restricted] at loaded
  · subst result
    simp
  · split at loaded <;> simp_all
    subst result
    simp_all

-- Equivalent lists in any order, with duplicates, are accepted as the same
-- restriction and the current list is left unchanged.
theorem equivalent_lists_migrate (old current : List String)
    (restricted : old.isEmpty = false) (equivalent : normalize current = normalize old) :
    migrate old (some current) = .ok (some current) := by
  simp [migrate, restricted, equivalent]

-- An empty legacy list preserves the current setting, including its absence.
theorem empty_migration (current : Option (List String)) : migrate [] current = .ok current :=
  -- The empty list uses the first branch.
  rfl

-- A flag the endpoint accepts is the value in effect, even over a file the
-- migration refused: the check runs once, on what the flags leave.
theorem flag_wins (file : Except Unit (Option (List String))) (value : String) :
    start file (.valid value) = .ok (some value) := by
  rfl

-- A flag the endpoint refuses stops the start, even over a file that loads.
theorem flag_refused (file : Except Unit (Option (List String))) :
    start file .invalid = .error () := by
  rfl

-- The outer option says whether the current key occurs in the file.
def migrateBind (old : Option Nat) (current : Option (Option Nat)) :
    Except Unit (Option (Option Nat)) :=
  -- A null legacy bind leaves the current key alone.
  match old with
  | none => .ok current
  -- A real legacy bind supplies a missing key or agrees with an explicit one.
  | some value => match current with
    | none => .ok (some (some value))
    | some setting => if setting = some value then .ok current else .error ()

-- A null legacy bind preserves the current setting, including an explicit null.
theorem unset_bind (current : Option (Option Nat)) : migrateBind none current = .ok current :=
  -- The null legacy bind uses the first branch.
  rfl

-- An accepted non-null legacy bind supplies the resulting setting.
theorem bind_preserved (value : Nat) (current result : Option (Option Nat))
    (loaded : migrateBind (some value) current = .ok result) :
    result = some (some value) := by
  -- A new setting is copied, or an equal setting is kept.
  cases current <;> simp [migrateBind] at loaded
  · exact loaded.symm
  · split at loaded <;> simp_all
