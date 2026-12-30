/-!
A reader orders A, B and C in a collection or a refreshed view. Skipping A
and fetching one row must give B. A zero count must give no rows, and an
unsupported request must fail rather than returning an unlimited result.

Rust: crates/database/pg-compat/src/bridge/dml.rs
`fetch_limit`, `describe_target`, `describe_operand_fetch`, `translate_query`
-/
namespace PgFetchPage -- Describe the row bound independently of the values in the table.

inductive Bound where -- How much of the ordered result did the reader ask for?
  | absent -- No FETCH clause, or an explicit null count: keep the rest.
  | omitted -- FETCH NEXT ROW ONLY has no number, so the count is one.
  | count (n : Nat) -- A literal or a bound parameter gives a nonnegative count.
  | unsupported -- The server cannot honor this request as written.

-- A successful page contains a list, possibly empty. Failure has no list at all.
def page {α : Type} (rows : List α) (offset : Nat) (bound : Bound) : Option (List α) :=
  let rest := rows.drop offset -- Skip rows before applying the requested count.
  match bound with -- Only the remaining rows can appear in the answer.
  | .absent => some rest -- No cap was requested.
  | .omitted => some (rest.take 1) -- Keep just the next row, if there is one.
  | .count n => some (rest.take n) -- Stop at the cap or the end of the input.
  | .unsupported => none -- Refuse instead of returning an unrelated page.

-- Leaving the number out of FETCH is exactly the same as writing one.
theorem default_one {α : Type} (rows : List α) (offset : Nat) :
    page rows offset .omitted = page rows offset (.count 1) := rfl -- Both paths take one row.

-- A count of zero succeeds with no rows, no matter where the page starts.
theorem no_rows {α : Type} (rows : List α) (offset : Nat) :
    page rows offset (.count 0) = some [] := rfl -- Taking zero always returns the empty list.

-- A page has exactly the smaller of the requested count and the number of rows left.
theorem length_bound {α : Type} (rows : List α) (offset n : Nat) :
    (page rows offset (.count n)).map List.length = some (min n (rows.length - offset)) := by
  simp [page] -- Dropping more than the input leaves zero, and taking cannot add rows.

-- Even after the last row, an unsupported request is different from an unlimited read.
theorem refused {α : Type} (rows : List α) (offset : Nat) :
    page rows offset .unsupported ≠ page rows offset .absent := by
  simp [page] -- An error cannot equal any successful list, not even an empty one.

end PgFetchPage -- These promises hold for any ordered list and any offset.
