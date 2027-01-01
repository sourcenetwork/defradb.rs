/-!
A rollup refresh can see a replacement source with the same genesis. The
reader must not reuse a different source’s commit height or count an already
closed bucket twice. It must still include new samples after the boundary.

Rust owner: crates/database/db/src/downsample/execute.rs
`process_source_doc_for_plan`, `write`.
-/
namespace WindowHistory

-- The series outlives its source. Heights order commits of one local source
-- only. The end of a published bucket still fences every replacement.
structure Cursor where -- What a published target remembers.
  owner : Option Nat -- An earlier installation may not yet have a local owner.
  height : Nat -- Highest source commit included in the target.
  boundary : Nat -- First instant outside the closed bucket.

def resume (c : Cursor) (source : Nat) : Nat := -- Find the exclusive lower bound for this read.
  if c.owner = some source then c.height else 0 -- A new history starts at its own first commit.

def pending (c : Cursor) (source : Nat) (rows : List (Nat × Nat)) := -- Rows carry height and timestamp in commit order.
  (rows.filter fun row => decide (resume c source < row.1)).dropWhile -- Read only the unconsumed suffix.
    (fun row => decide (row.2 < c.boundary)) -- The replacement may replay an already closed prefix.

-- A replayed genesis followed by an eligible sample cannot lose that sample,
-- irrespective of the former height. The rest of the bucket stays intact.
theorem replace (c : Cursor) (source h time : Nat) (rest : List (Nat × Nat)) -- Choose any old target and new reading.
    (newOwner : c.owner ≠ some source) (closed : 0 < c.boundary) -- The old bucket includes time zero.
    (positive : 0 < h) (later : c.boundary ≤ time) -- The next sample belongs to a later window.
    (valid : ∀ row ∈ rest, 0 < row.1) : -- Source commits have positive heights.
    pending c source ((1, 0) :: (h, time) :: rest) = (h, time) :: rest := by -- Drop only the already closed prefix.
  have keep : rest.filter (fun row => decide (0 < row.1)) = rest := by -- Every remaining height qualifies.
    apply List.filter_eq_self.mpr -- Reduce filtering to a pointwise condition.
    intro row mem -- Take one remaining reading.
    exact decide_eq_true (valid row mem) -- Its positive height is sufficient.
  simp [pending, resume, newOwner, closed, positive, Nat.not_lt.mpr later, keep] -- Keep the first new sample too.

theorem stale (owner h endTime time old : Nat) (earlier : old ≤ h) : -- Replaying a stale height from the same history cannot advance it.
    pending ⟨some owner, h, endTime⟩ owner [(old, time)] = [] := by -- Even a different timestamp cannot bypass the cursor.
  simp [pending, resume, Nat.not_lt.mpr earlier] -- Filter out the stale commit before testing time.

end WindowHistory
