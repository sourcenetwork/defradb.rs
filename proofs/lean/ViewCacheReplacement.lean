-- A cache rewrite deletes every old row, then adds the new rows in order.
-- Rows outside the rewritten view are represented by a separate list.
-- Correspondence: crates/database/db/src/view/cache_replace.rs ReplaceViewCache::run.
namespace ViewCacheReplacement

-- The cached rows of the selected view and of other views.
structure Cache where
  -- Rows selected by the prefix for the refreshed view.
  selected : List Nat
  -- Rows whose keys have other prefixes.
  others : List Nat

-- Clear the selected prefix and write the new rows into that prefix.
def replace (before : Cache) (newRows : List Nat) : Cache :=
  -- Reuse the original rows outside the selected prefix.
  { selected := newRows, others := before.others }

-- A successful replacement contains just the new rows in the selected view.
theorem selected_rows (before : Cache) (newRows : List Nat) :
    (replace before newRows).selected = newRows := by
  -- Reading the selected field yields the supplied replacement rows.
  rfl

-- Replacement keeps every row belonging to another view.
theorem other_rows (before : Cache) (newRows : List Nat) :
    (replace before newRows).others = before.others := by
  -- The operation copied the rows outside the selected view.
  rfl

end ViewCacheReplacement

-- The namespace store uses a view prefix followed by a row index.
-- Model each prefix as its own natural number, followed by numbered rows.
namespace ViewCacheKeys

-- A cache entry carries its view prefix and its index and value within that view.
abbrev Entry := Nat × (Nat × Nat)

-- Keep entries outside the refreshed prefix and add rows with fresh indices.
def replacePrefix (view : Nat) (before : List Entry) (rows : List Nat) : List Entry :=
  before.filter (fun entry => entry.1 != view) ++
    rows.zipIdx.map (fun (value, index) => (view, index, value))

-- The affected prefix contains only the newly numbered rows.
theorem selected_keys (view : Nat) (before : List Entry) (rows : List Nat) :
    (replacePrefix view before rows).filter (fun entry => entry.1 == view) =
      rows.zipIdx.map (fun (value, index) => (view, index, value)) := by
  -- No retained key has this prefix, and every inserted key has it.
  have disjoint (entry : Entry) : (entry.1 == view && entry.1 != view) = false := by
    -- If the key matches, the condition to keep it is false.
    cases h : entry.1 == view <;> simp [h, bne]
  -- Filtering with a condition that is always false keeps nothing.
  have none : before.filter (fun _ => false) = [] := by simp
  -- Filtering with a condition that is always true keeps every row.
  have all : rows.zipIdx.filter (fun _ => true) = rows.zipIdx :=
    List.filter_eq_self.mpr (by simp)
  -- Apply both facts to the two sides of the replacement list.
  simp [replacePrefix, List.filter_filter, List.filter_map, Function.comp_def,
    disjoint, none, all]

-- A different prefix keeps precisely the entries it had before publication.
theorem other_keys (view other : Nat) (different : other ≠ view)
    (before : List Entry) (rows : List Nat) :
    (replacePrefix view before rows).filter (fun entry => entry.1 == other) =
      before.filter (fun entry => entry.1 == other) := by
  -- None of the newly numbered keys can have the other prefix.
  have unequal : (view == other) = false := beq_eq_false_iff_ne.mpr different.symm
  -- Filtering out all the new keys leaves no new entries in the other view.
  have none : rows.zipIdx.filter (fun _ => false) = [] := by simp
  -- The only remaining entries came from the original list.
  simp [replacePrefix, List.filter_filter, List.filter_map, Function.comp_def, unequal, none]
  -- An entry with the other prefix always survived the removal.
  apply List.filter_congr
  -- Compare the filters on each original entry.
  intro entry _
  -- Both filters agree whether the entry has the other prefix or not.
  by_cases equal : entry.1 = other
  · simp [equal, different]
  · simp [equal]

end ViewCacheKeys
