-- A deferred index can be stale only for documents it still owes.
-- IndexManager::read_index checks those documents live or asks for a scan.
namespace IndexMaintenance.Overlay

-- A document matches exactly when its live value matches, on either path.
theorem exact (owed stored live : Bool) (count cap : Nat)
    (settled : owed = false → stored = live) :
    -- The scan reads every document live; the overlay reads only owed ones live.
    (if count > cap then live else if owed then live else stored) = live := by
  by_cases over : count > cap -- Decide whether the caller must scan.
  · simp [over] -- A scan uses the live value directly.
  · cases owed with -- Within the bound, check each kind of document.
    | false => simp [over, settled rfl] -- Settled entries are current.
    | true => simp [over] -- Owed entries are replaced with live values.

-- db/src/read/index_entries.rs candidate_short_ids may decline narrowing.
-- A matching row keeps its original score whether narrowed or scored globally.
theorem score (matchesRow narrowed : Bool) (value : Nat) :
    -- Narrowing scores only matching rows; the final filter always applies.
    (if matchesRow then (if !narrowed || matchesRow then some value else none) else none) =
      (if matchesRow then some value else none) := by
  cases matchesRow <;> simp -- Excluded rows vanish; included rows keep their score.

-- owed::waiting needs only one distinct ID past the limit to detect overflow.
theorem probe (count cap : Nat) : min count (cap + 1) ≤ cap + 1 ∧
    (min count (cap + 1) > cap ↔ count > cap) := by
  omega -- Both the exact count and the capped count make the same decision.

-- On wasm LiveKeys keeps the nearest keys by evicting the farthest at capacity.
theorem page (size cap : Nat) (fits : size ≤ cap) :
    (if size + 1 > cap then size else size + 1) ≤ cap := by
  split <;> omega -- A new distinct key either fits or displaces one existing key.

-- crates/database/db/src/index/manager/live_keys/runs.rs: Run::merge.
-- Each sorted run exposes its nearest remaining key. The nearer of two heads
-- is no farther than any key in either run, in either scan direction.
theorem mergeHead (a b x : Nat) (reverse : Bool)
    (inRun : if reverse then x ≤ a ∨ x ≤ b else a ≤ x ∨ b ≤ x) :
    (if reverse then x ≤ max a b else min a b ≤ x) := by
  cases reverse <;> simp at * <;> omega -- Compare the two front keys.

-- A large seek reads live keys directly, never the stale index or a full overlay.
def scanKey (owed stored live count cap : Nat) : Nat :=
  if count > cap then live else if owed = 0 then stored else live

-- IndexManager.read_index_for_scan retains the seek even above the limit.
-- The live key, including its tie breaker, must pass the saved exclusive bound.
theorem boundary (owed stored live saved count cap : Nat) (reverse : Bool)
    (settled : owed = 0 → stored = live) :
    -- An active seek never switches to the ID-based scan, even on overflow.
    let key := scanKey owed stored live count cap
    (if reverse then key < saved else saved < key) ↔
      (if reverse then live < saved else saved < live) := by
  by_cases clean : owed = 0 -- Only settled rows may use their stored keys.
  · simp [scanKey, clean, settled clean] -- The stored key is current.
  · simp [scanKey, clean] -- A pending row supplies its live key.

end IndexMaintenance.Overlay
