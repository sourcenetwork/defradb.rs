/-!
# ChunkPassages: a page of passages filled from the nearest chunks

The story, in plain words. A reader asks for the `k` passages nearest to a query
vector. The slow answer checks every chunk, sorts the ones the reader may see,
nearest first and by short ID when two are as near, and shows the first `k`.

The fast way gets the nearest chunks from the vector index, already in that
order, checks them one after another and keeps the best `k`. When at least `k`
pass it never looks at the rest. `page_from_prefix` says that this is the very same page, row by row and in the
same order, as long as the chunks it looked at really come before the rest. Only
an exact index promises that.

When fewer than `k` pass, the fast way asks for more, and what comes competes
with what was found before. When asking for more is no use, the slow way runs.
Neither sorts everything: both keep the best `k` rows seen so far and drop any
row that falls behind them. `keep_is_take_sorted` says that what they keep is
the first `k` of the full sort.

What must never happen: a page that differs from the slow answer. The two
promises rule that out.

Code it models:
  crates/engine/query/src/plan/chunk_similarity/passages.rs Passages::take (the best `k` that pass, taken in the index's order)
  crates/engine/query/src/plan/chunk_similarity/nearest.rs  Nearest::add, Nearest::into_rows (the best `k` kept)
-/

namespace ChunkPassages

-- Promise (page_from_prefix): when `k` of the chunks looked at (`pre`) passed the
-- check, the first `k` that pass among all chunks are the first `k` that passed
-- among those, whatever the rest (`rest`) holds.
theorem page_from_prefix {Chunk : Type} (ok : Chunk → Bool) (pre rest : List Chunk) (k : Nat)
    (enough : k ≤ (pre.filter ok).length) :
    -- The page over everything is the page over what was looked at.
    ((pre ++ rest).filter ok).take k = (pre.filter ok).take k := by
  -- Checking two lists one after the other is checking each on its own.
  rw [List.filter_append]
  -- The first `k` of two lists in a row come from the first one when it has `k`.
  exact List.take_append_of_le_length enough

-- A scored row: how near it is, and when it was read. A row with no score has 0,
-- and every real score is above 0, so it sorts last.
structure Row where
  -- How near the row is; larger is nearer.
  score : Nat
  -- The row's place in the scan; smaller was read earlier.
  seq : Nat

-- Whether row `a` goes before row `b`: nearer, or as near and read earlier.
def before (a b : Row) : Bool :=
  -- The score decides, and the place in the scan breaks a tie.
  a.score > b.score || (a.score == b.score && a.seq ≤ b.seq)

-- Puts row `x` into a sorted list at its place.
def ins (x : Row) : List Row → List Row
  -- Into an empty list: the row alone.
  | [] => [x]
  -- In front of the first row it goes before, else further down.
  | y :: ys => if before x y then x :: y :: ys else y :: ins x ys

-- The full sort: every row put in, one after another.
def sorted (rows : List Row) : List Row :=
  -- Start empty and insert each row.
  rows.foldl (fun acc x => ins x acc) []

-- What either way keeps: after each row only the best `k` stay.
def keep (k : Nat) (rows : List Row) : List Row :=
  -- Start empty, insert each row, and cut the list back to `k`.
  rows.foldl (fun acc x => (ins x acc).take k) []

-- Cutting a list to `k` behind one row in front changes nothing in the first `k`.
theorem take_cons_take {α : Type} (k : Nat) (y : α) (ys : List α) :
    -- The first `k` are the row in front and the first few of the rest.
    (y :: ys.take k).take k = (y :: ys).take k := by
  -- Either no row is wanted, or at least one is.
  cases k with
  -- None wanted: both sides are empty.
  | zero => rfl
  -- The row in front, then the first `j` of the rest, on both sides.
  | succ j =>
    -- Unfold one step of `take` on each side.
    simp only [List.take_succ_cons]
    -- Cutting to `j + 1` first leaves the first `j` as they are.
    rw [List.take_take, Nat.min_eq_left (Nat.le_succ j)]

-- A row dropped behind the first `k` can't come back: inserting into the cut
-- list gives the same first `k` as inserting into the whole list.
theorem take_ins (x : Row) (ys : List Row) : ∀ k : Nat,
    -- Cut, insert, cut is insert, cut.
    (ins x (ys.take k)).take k = (ins x ys).take k := by
  -- Walk down the list.
  induction ys with
  -- An empty list is already cut.
  | nil => intro k; simp [ins]
  -- One row in front, and the rest by induction.
  | cons y ys ih =>
    -- For any page size.
    intro k
    -- Either no row is wanted, or at least one is.
    cases k with
    -- None wanted: both sides are empty.
    | zero => simp
    -- At least one wanted: the row in front stays in the cut list.
    | succ j =>
      -- Unfold one step of `take` and of `ins` on both sides.
      simp only [List.take_succ_cons, ins]
      -- Split on whether the new row goes in front.
      by_cases h : before x y = true
      -- It does: the same two rows lead both sides.
      · simp only [h, if_true, List.take_succ_cons]
        -- Behind the new row, cutting first changes nothing.
        rw [take_cons_take]
      -- It doesn't: the old row leads both sides.
      · rw [if_neg h, if_neg h]
        -- Behind that old row, only the first `j` of the rest matter.
        simp only [List.take_succ_cons]
        -- And those agree by induction.
        rw [ih j]

-- The same from any two starting lists that agree on their first `k` rows.
theorem keep_from (k : Nat) (rows : List Row) : ∀ kept full : List Row,
    -- The kept list is the first `k` of the full one,
    kept = full.take k →
    -- and stays so after every row.
    rows.foldl (fun acc x => (ins x acc).take k) kept
      = (rows.foldl (fun acc x => ins x acc) full).take k := by
  -- Walk through the rows still to come.
  induction rows with
  -- None left: the two lists agree already.
  | nil => intro kept full h; simpa using h
  -- One more row, then the rest by induction.
  | cons x xs ih =>
    -- Take any two lists that agree.
    intro kept full h
    -- Both take the row in.
    simp only [List.foldl_cons]
    -- They still agree after it, by `take_ins`.
    exact ih _ _ (by rw [h, take_ins])

-- Promise (keep_is_take_sorted): the rows either way keeps are the first `k`
-- of the full sort, in the same order.
theorem keep_is_take_sorted (k : Nat) (rows : List Row) :
    -- Keeping `k` along the way is sorting everything and taking `k`.
    keep k rows = (sorted rows).take k := by
  -- Both start from the empty list, which agrees with itself.
  exact keep_from k rows [] [] (by simp)

end ChunkPassages
