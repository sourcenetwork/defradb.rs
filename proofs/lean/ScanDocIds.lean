-- A collection scan is handed no ID restriction or a list of allowed IDs.
-- Showing deleted documents changes visibility, never the ID restriction.
-- An empty list must stop the scan before it opens a stream or walks a buffer.
-- Rust: crates/engine/query/src/plan/scan.rs with_doc_ids, init, next
-- Rust: crates/engine/query/src/runner/plan.rs build_plan
namespace ScanDocIds

-- An ordinary candidate carries its ID and the deletion marker to return.
structure Row where
  -- Numbers stand for canonical document IDs.
  id : Nat
  -- True marks a deleted document.
  deleted : Bool

-- The scan starts with a stream, a buffer, or no work left to do.
inductive Source where
  | stream     -- Ask storage for one row at a time.
  | buffer     -- The caller already supplied the candidate rows.
  | exhausted  -- Neither source needs to be touched.

-- Only an explicit empty list rules out every candidate before reading.
def startSource (ids : Option (List Nat)) (source : Source) : Source :=
  match ids with              -- Check the argument before starting either loop.
  | some [] => .exhausted     -- A list with no entries cannot name a row.
  | _ => source               -- Keep the chosen source in every other case.

-- With no list (omitted or null), a row need only pass visibility.
def allowed (ids : Option (List Nat)) (row : Row) : Bool :=
  match ids with                      -- Check the restriction stored by the scan.
  | none => true                      -- All IDs pass if the caller supplied no list.
  | some keys => keys.contains row.id -- A supplied list must name this row.

-- Model both loops over their candidate rows, before any additional filter.
def scan (ids : Option (List Nat)) (showDeleted : Bool) (source : Source)
    (rows : List Row) : List Row :=
  -- A stopped scan cannot draw any candidates.
  match startSource ids source with
  | .exhausted => [] -- Return immediately without filtering the input.
  -- Both loops retain the original row, including its marker.
  | _ => rows.filter fun row =>               -- Keep only the rows passing both gates:
      (showDeleted || !row.deleted) &&        -- the caller can see this deletion status,
      allowed ids row                         -- and the caller asked for this ID.

-- An empty request neither uses a source nor yields a row, even with deletions enabled.
theorem empty_stops (source : Source) (rows : List Row) (showDeleted : Bool) :
    startSource (some []) source = .exhausted ∧   -- Neither source opens.
    scan (some []) showDeleted source rows = [] := by -- Nothing comes out.
  -- The early exit precedes both source branches.
  exact ⟨rfl, rfl⟩

-- For every list and either source, early exhaustion is equivalent to filtering all candidates.
theorem exact_filter (ids : Option (List Nat)) (rows : List Row) (source : Source)
    (ready : source ≠ .exhausted) (showDeleted : Bool) : -- Start with either real source.
    scan ids showDeleted source rows =                   -- Compare the optimized scan
      rows.filter (fun row => (showDeleted || !row.deleted) && allowed ids row) := by -- to testing every row.
  -- Omission and a nonempty list both leave the original source available.
  cases ids with -- Separate no restriction from an explicit list.
  | none => cases source <;> simp_all [scan, startSource] -- Both real sources keep their loops.
  | some keys => -- The list might be empty.
    cases keys with -- Test exactly the zero-length boundary.
    | nil => simp [scan, startSource, allowed] -- No row can belong to the empty list.
    | cons key rest => cases source <;> simp_all [scan, startSource] -- Each real source runs its filter.

-- A singleton can return exactly its own visible rows, with their markers unchanged.
theorem singleton_visible (key : Nat) (row : Row) (rows : List Row) (source : Source)
    (ready : source ≠ .exhausted) (showDeleted : Bool) :
    row ∈ scan (some [key]) showDeleted source rows ↔ -- The scan returns this row exactly when
      row ∈ rows ∧ (showDeleted = true ∨ row.deleted = false) ∧ row.id = key := by -- it exists, is visible and matches.
  -- Filtering the original rows adds just visibility and equality with the key.
  rw [exact_filter _ _ _ ready] -- Replace early exhaustion with the equivalent filter.
  simp [allowed] -- A one-entry list admits just its sole entry.

-- Omitting the list with showDeleted enabled preserves the entire input in order.
theorem unrestricted (rows : List Row) (source : Source) (ready : source ≠ .exhausted) :
    scan none true source rows = rows := by
  -- Neither test can reject a candidate.
  rw [exact_filter _ _ _ ready] -- Use the same filter for both sources.
  simp [allowed] -- Filtering on a condition that always passes leaves the input intact.

end ScanDocIds
